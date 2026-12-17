//! The native host renders a projection; the desktop alone binds it to a
//! processor, project revision and preset IDs. No Tauri endpoint in the child.
use super::{DesktopFacade, InstanceId, NativeEditors, NativePluginEditor, PluginEditorState};
use float_engine::{BarAction, BarPreset, BarRequest, EditorBar};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};
use tauri::Manager;
use uuid::Uuid;

const PAGE_SIZE: usize = 12;
const UNAVAILABLE: &str = "Plugin setting unavailable";

fn label(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).take(64).collect()
}

fn default_path(dir: &Path, product: &str) -> PathBuf {
    dir.join(format!(
        "vst-default-{}",
        blake3::hash(product.as_bytes()).to_hex()
    ))
}

fn read_default(path: &Path) -> Option<String> {
    let id = std::fs::read_to_string(path).ok()?;
    (id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit())).then_some(id)
}

fn remember_default(path: &Path, id: &str) -> std::io::Result<()> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(std::io::ErrorKind::NotFound)?)?;
    file.write_all(id.as_bytes())?;
    file.persist(path)?;
    Ok(())
}

#[derive(Clone, Default)]
struct Page {
    offset: usize,
    ids: Vec<String>,
}

impl Page {
    fn publish(
        &mut self,
        data: &Value,
        offset: usize,
        projection: &mut EditorBar,
    ) -> Result<(), String> {
        let rows = data["presets"].as_array().ok_or(UNAVAILABLE)?;
        let mut choices = Vec::new();
        let mut ids = Vec::new();
        for row in rows.iter().take(PAGE_SIZE) {
            let id = row["preset_id"].as_str().ok_or(UNAVAILABLE)?;
            let name = label(row["name"].as_str().ok_or(UNAVAILABLE)?);
            let bank = (row["source"] != "library").then(|| {
                let parts = row["bank"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>();
                if parts.is_empty() {
                    "Factory".to_owned()
                } else {
                    label(&parts.join(" / "))
                }
            });
            ids.push(id.to_owned());
            choices.push(BarPreset { name, bank });
        }
        self.offset = offset;
        self.ids = ids;
        projection.rows = choices;
        projection.previous = offset != 0;
        projection.more = rows.len() > PAGE_SIZE || !data["next_offset"].is_null();
        Ok(())
    }

    fn adjacent(&self, direction: i8, more: bool) -> Result<usize, String> {
        match direction {
            0 => Ok(self.offset),
            1 if more => self
                .offset
                .checked_add(PAGE_SIZE)
                .ok_or_else(|| UNAVAILABLE.into()),
            -1 => self
                .offset
                .checked_sub(PAGE_SIZE)
                .ok_or_else(|| UNAVAILABLE.into()),
            _ => Err(UNAVAILABLE.into()),
        }
    }

    fn row(&self, index: usize) -> Result<String, String> {
        self.ids
            .get(index)
            .cloned()
            .ok_or_else(|| UNAVAILABLE.into())
    }
}

#[derive(Clone)]
pub(crate) struct Controller {
    app: tauri::AppHandle,
    instance: InstanceId,
    product: String,
    revision: u64,
    generation: u64,
    selected_id: Option<String>,
    default: Option<String>,
    page: Page,
    pub(super) projection: EditorBar,
}

fn current(request: &BarRequest, ticket: Uuid, revision: u64, actual: u64) -> bool {
    request.ticket == ticket && revision == actual
}

impl Controller {
    pub(crate) fn new(
        app: &tauri::AppHandle,
        state: &PluginEditorState,
        resume: Option<Self>,
    ) -> Self {
        let product = state.plugin_id.id.to_string();
        let default = crate::config_dir_for_app(app)
            .ok()
            .and_then(|dir| read_default(&default_path(&dir, &product)));
        let mut controller = resume
            .filter(|old| old.instance == state.instance_id && old.product == product)
            .unwrap_or_else(|| Self {
                app: app.clone(),
                instance: state.instance_id,
                product,
                revision: state.revision,
                generation: state.graph_generation,
                selected_id: None,
                default: None,
                page: Page::default(),
                projection: EditorBar::default(),
            });
        controller.default = default;
        controller.projection.japanese = crate::native_menu_is_japanese(app);
        controller.projection.dark =
            crate::appearance::native_theme(crate::appearance::saved_preference(app))
                .map(|theme| theme == tauri::Theme::Dark);
        controller.refresh(state);
        controller
    }

    fn refresh(&mut self, state: &PluginEditorState) {
        self.projection.ticket = Uuid::new_v4();
        self.projection.enabled = state.enabled;
        self.projection.recall = self.default.is_some();
        self.revision = state.revision;
        self.generation = state.graph_generation;
    }

    fn execute(&self, facade: &DesktopFacade, request: Value) -> Result<Value, String> {
        let dir = crate::config_dir_for_app(&self.app)?;
        let catalog = self
            .app
            .state::<crate::plugin_catalog::PluginCatalogManager>()
            .snapshot();
        crate::agent_plugin_presets::editor::execute(
            facade,
            &catalog.plugins,
            &dir,
            self.instance,
            self.revision,
            request,
        )
    }

    fn list(&mut self, facade: &DesktopFacade, direction: i8) -> Result<(), String> {
        let offset = self.page.adjacent(direction, self.projection.more)?;
        let data = self.execute(facade, json!({"action":"list", "offset":offset}))?;
        self.page.publish(&data, offset, &mut self.projection)
    }

    fn step(&mut self, facade: &DesktopFacade, forward: bool) -> Result<String, String> {
        if self.page.ids.is_empty() {
            self.list(facade, 0)?;
        }
        if let Some(i) = self
            .page
            .ids
            .iter()
            .position(|id| Some(id) == self.selected_id.as_ref())
        {
            if forward && i + 1 < self.page.ids.len() {
                return self.page.row(i + 1);
            }
            if !forward && i > 0 {
                return self.page.row(i - 1);
            }
            if forward && self.projection.more {
                self.list(facade, 1)?;
            }
            if !forward && self.projection.previous {
                self.list(facade, -1)?;
            }
        }
        self.page.row(if forward {
            0
        } else {
            self.page.ids.len().saturating_sub(1)
        })
    }

    fn apply(&mut self, facade: &DesktopFacade, action: BarAction) -> Result<(), String> {
        let id = match action {
            BarAction::Power {} => {
                facade.set_plugin_editor_enabled(
                    self.instance,
                    !self.projection.enabled,
                    self.revision,
                )?;
                return Ok(());
            }
            BarAction::List { direction } => return self.list(facade, direction),
            BarAction::Save { name, make_default } => {
                let saved = self.execute(
                    facade,
                    json!({"action":"save", "name":name, "partner":true}),
                )?;
                let id = saved["preset_id"].as_str().ok_or(UNAVAILABLE)?.to_owned();
                self.projection.selected = Some(label(saved["name"].as_str().unwrap_or(&name)));
                self.selected_id = Some(id.clone());
                // Invalidate row indices: a newly saved sound may change sort order.
                self.page = Page::default();
                self.projection.rows.clear();
                self.projection.more = false;
                self.projection.previous = false;
                if make_default {
                    let dir = crate::config_dir_for_app(&self.app)?;
                    remember_default(&default_path(&dir, &self.product), &id)
                        .map_err(|_| UNAVAILABLE)?;
                    self.default = Some(id);
                }
                return Ok(());
            }
            BarAction::Recall {} => self.default.clone().ok_or(UNAVAILABLE)?,
            BarAction::Load { index } => self.page.row(usize::from(index))?,
            BarAction::Step { forward } => self.step(facade, forward)?,
        };
        let loaded = self.execute(facade, json!({"action":"load", "preset_id":id}))?;
        self.projection.selected = loaded["preset"]["name"].as_str().map(label);
        self.projection.error = loaded["outcome"] == "committed_save_failed";
        self.selected_id = Some(id);
        Ok(())
    }

    // A dedicated non-RT worker lets the gesture supervisor answer capture
    // fences while a preset is saved or restored. Both gates are shared with
    // close/reopen and project handoff. No registry mutex survives an IPC call.
    pub(super) fn start(
        self,
        editors: NativeEditors,
        session: Uuid,
        facade: DesktopFacade,
        editor: NativePluginEditor,
        inspection: Arc<Mutex<()>>,
    ) -> std::io::Result<()> {
        let instance = self.instance;
        let mut worker = Worker {
            bar: self,
            editor,
            facade,
            session,
            inspection,
            last_check: Instant::now(),
            dirty: false,
        };
        std::thread::Builder::new()
            .name("float-native-settings".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(85));
                    let result = editors.with_window_operation(instance, || {
                        let outcome =
                            editors.with_instance_operation(instance, || worker.tick(&editors))?;
                        if outcome == Tick::Reopen {
                            // Still under the window gate. open_window takes the
                            // instance gate itself and reaps the old supervisor.
                            crate::plugin_editors::open_window(
                                &worker.bar.app,
                                &editors,
                                &worker.facade,
                                instance,
                                true,
                                Some(worker.bar.clone()),
                            )?;
                        }
                        Ok(outcome)
                    });
                    if !matches!(result, Ok(Tick::Continue)) {
                        break;
                    }
                }
            })?;
        Ok(())
    }
}

struct Worker {
    bar: Controller,
    editor: NativePluginEditor,
    facade: DesktopFacade,
    session: Uuid,
    inspection: Arc<Mutex<()>>,
    last_check: Instant,
    dirty: bool,
}

impl Worker {
    fn same_processor(&self) -> bool {
        self.facade
            .native_plugin_editor(self.bar.instance)
            .ok()
            .flatten()
            .is_some_and(|other| self.editor.same_processor(&other))
    }

    fn process(&mut self, editors: &NativeEditors, request: BarRequest) -> Result<Tick, String> {
        let save_or_load = !matches!(request.action, BarAction::List { .. } | BarAction::Power {});
        let may_replace = matches!(
            request.action,
            BarAction::Load { .. }
                | BarAction::Step { .. }
                | BarAction::Recall {}
                | BarAction::Power {}
        );
        let instance = self.bar.instance;
        self.bar.projection.error = false;
        self.dirty = true;
        // Never honor a previous session's request, even when the same WebView
        // is unparked. Reject before flushing, which can itself commit gestures.
        if request.ticket != self.bar.projection.ticket || !self.same_processor() {
            self.bar.projection.error = true;
            return Ok(Tick::Continue);
        }
        let settled = !save_or_load || editors.flush_pending_gestures().is_ok();
        let _guard = self.inspection.lock().map_err(|_| UNAVAILABLE)?;
        if !matches!(self.editor.status(), Ok(Some(_))) || !self.same_processor() {
            return Ok(Tick::Stop);
        }
        let revision = self.facade.plugin_instance_revision(instance)?;
        if !settled
            || !revision.exists
            || revision.graph_generation != self.bar.generation
            || !current(
                &request,
                self.bar.projection.ticket,
                self.bar.revision,
                revision.revision.get(),
            )
            || self.bar.apply(&self.facade, request.action).is_err()
        {
            self.bar.projection.error = true;
        } else if may_replace && !self.same_processor() {
            // Follow only a committed action, never a closed or retargeted view.
            let state = self.facade.plugin_editor_state(instance)?;
            return Ok(
                if state.plugin_id.id == self.bar.product
                    && matches!(self.editor.status(), Ok(Some(_)))
                {
                    Tick::Reopen
                } else {
                    Tick::Stop
                },
            );
        }
        Ok(Tick::Continue)
    }

    fn tick(&mut self, editors: &NativeEditors) -> Result<Tick, String> {
        let instance = self.bar.instance;
        let live = editors
            .sessions
            .lock()
            .map_err(|_| UNAVAILABLE)?
            .get(&instance)
            .is_some_and(|s| {
                s.id == self.session
                    && !s.stop.load(Ordering::Acquire)
                    && s.worker.as_ref().is_some_and(|w| !w.is_finished())
            });
        if !live || editors.handoff_active.load(Ordering::Acquire) {
            return Ok(Tick::Stop);
        }
        if let Ok(Some(request)) = self.editor.bar_request() {
            let outcome = self.process(editors, request)?;
            if outcome != Tick::Continue {
                return Ok(outcome);
            }
        }
        if self.dirty || self.last_check.elapsed() >= Duration::from_millis(500) {
            self.last_check = Instant::now();
            let changed = self.facade.plugin_editor_state_if_changed(
                instance,
                (!self.dirty).then_some(self.bar.revision),
                Some(self.bar.generation),
            )?;
            if let Some(state) = changed {
                if state.plugin_id.id != self.bar.product || !self.same_processor() {
                    return Ok(Tick::Stop);
                }
                self.bar.refresh(&state);
                self.dirty = self.editor.update_bar(&self.bar.projection).is_err();
            }
        }
        Ok(Tick::Continue)
    }
}

#[derive(PartialEq)]
enum Tick {
    Continue,
    Reopen,
    Stop,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_tickets_bind_visible_indices_to_the_exact_revision() {
        let ticket = Uuid::new_v4();
        let request = BarRequest {
            ticket,
            action: BarAction::Load { index: 1 },
        };
        assert!(current(&request, ticket, 7, 7));
        assert!(!current(&request, ticket, 7, 8));
        assert!(!current(&request, Uuid::new_v4(), 7, 7));
        let mut page = Page::default();
        let mut view = EditorBar::default();
        let presets: Vec<_> = (0..=PAGE_SIZE).map(|i| json!({"preset_id":format!("host-only-{i}"), "source":"library", "name":"A\nB"})).collect();
        page.publish(&json!({"presets":presets}), 0, &mut view)
            .unwrap();
        assert_eq!(view.rows.len(), PAGE_SIZE);
        assert_eq!(view.rows[0].name, "AB");
        assert_eq!(page.row(1).unwrap(), "host-only-1");
        assert!(page.row(PAGE_SIZE).is_err());
        assert!(!serde_json::to_string(&view).unwrap().contains("host-only"));
        assert_eq!(page.adjacent(1, view.more), Ok(PAGE_SIZE));
        assert!(page.adjacent(-1, view.more).is_err());
        page.publish(
            &json!({"presets":[{"preset_id":"new", "name":"Piano", "bank":["Keys","Acoustic"]}]}),
            PAGE_SIZE,
            &mut view,
        )
        .unwrap();
        assert_eq!(view.rows[0].bank.as_deref(), Some("Keys / Acoustic"));
        assert!(view.previous && !view.more);
        assert_eq!(page.adjacent(-1, view.more), Ok(0));
        assert!(page.adjacent(1, view.more).is_err());
        assert!(page.row(1).is_err());
    }

    #[test]
    fn default_is_an_opaque_id_scoped_to_a_single_product() {
        let dir = tempfile::tempdir().unwrap();
        let path = default_path(dir.path(), "../product");
        assert_eq!(path.parent(), Some(dir.path()));
        remember_default(&path, "0123456789abcdef").unwrap();
        assert_eq!(read_default(&path).as_deref(), Some("0123456789abcdef"));
        assert!(read_default(&default_path(dir.path(), "other")).is_none());
        std::fs::write(&path, "../../path").unwrap();
        assert!(read_default(&path).is_none());
    }
}
