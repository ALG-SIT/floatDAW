//! The detached window cannot call arbitrary Agent operations or supply paths.
use super::*;
use crate::facade::PluginEditorState;
use float_core::{PluginBackendKind, SetEffectParam};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    List {
        offset: usize,
    },
    Save {
        name: String,
        partner: bool,
        replace: Option<String>,
        #[serde(default)]
        is_default: bool,
    },
    Load {
        preset_id: String,
    },
}

#[derive(serde::Serialize, Deserialize)]
struct Setting {
    preset_id: String,
    plugin_id: String,
    name: String,
    partner: bool,
    #[serde(default)]
    is_default: bool,
    values: BTreeMap<String, f64>,
}

fn read(dir: &Path) -> ToolResult<Vec<Setting>> {
    match std::fs::read(dir.join("builtin-settings-v1.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(desktop_error),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(desktop_error(e)),
    }
}

fn publish(dir: &Path, setting: Setting, replace: Option<String>) -> ToolResult<Value> {
    // The library is shared by independent project processes. Lock the stable
    // sidecar, not the file that will be atomically replaced.
    std::fs::create_dir_all(dir).map_err(desktop_error)?;
    let writer = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("builtin-settings-v1.lock"))
        .map_err(desktop_error)?;
    writer
        .try_lock()
        .map_err(|_| invalid("name", "Setting library busy."))?;
    let mut settings = read(dir)?;
    let result = json!(&setting);
    let existing = settings.iter_mut().find(|p| {
        p.plugin_id == setting.plugin_id
            && p.is_default == setting.is_default
            && (p.is_default || p.name.to_lowercase() == setting.name.to_lowercase())
    });
    match (existing, replace) {
        (Some(old), Some(id)) if old.preset_id == id => *old = setting,
        (None, None) => settings.push(setting),
        _ => return Err(invalid("name", "Name already exists or setting changed.")),
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(desktop_error)?;
    serde_json::to_writer(&mut tmp, &settings).map_err(desktop_error)?;
    tmp.as_file().sync_all().map_err(desktop_error)?;
    tmp.persist(dir.join("builtin-settings-v1.json"))
        .map_err(desktop_error)?;
    Ok(result)
}

pub(super) fn list_shared(dir: &Path, args: &ListArgs, limit: usize) -> ToolResult<Value> {
    let query = args.query.as_deref().unwrap_or_default().to_lowercase();
    let rows: Vec<_> = read(dir)?.into_iter()
        .filter(|p| p.partner && Some(&p.plugin_id) == args.plugin.as_ref()
            && query.split_whitespace().all(|w| p.name.to_lowercase().contains(w)))
        .map(|p| json!({"preset_id":p.preset_id,"name":p.name,"source":"library","plugin_id":p.plugin_id}))
        .collect();
    let total = rows.len();
    let offset = args.offset.unwrap_or_default().min(total);
    let end = (offset + limit).min(total);
    Ok(
        json!({"total":total,"returned":end-offset,"next_offset":(end<total).then_some(end),"presets":&rows[offset..end]}),
    )
}

pub(super) fn load_builtin(
    facade: &DesktopFacade,
    dir: &Path,
    args: LoadArgs,
    context: ApplyContext,
    shared_only: bool,
) -> ToolResult<Value> {
    let state = facade
        .plugin_editor_state(args.instance_id)
        .map_err(desktop_error)?;
    let id = crate::agent_music_operations::qualified_id(&state.plugin_id);
    let setting = read(dir)?
        .into_iter()
        .find(|p| p.preset_id == args.preset_id && p.plugin_id == id && (!shared_only || p.partner))
        .ok_or_else(|| invalid("preset_id", "No matching setting."))?;
    if state.plugin_id.backend != PluginBackendKind::BuiltIn
        || setting.values.is_empty()
        || setting.values.len() != state.parameters.len()
        || !state.parameters.iter().all(|p| {
            setting
                .values
                .get(&p.id)
                .is_some_and(|v| v.is_finite() && (p.minimum..=p.maximum).contains(v))
        })
    {
        return Err(invalid("preset_id", "Incompatible parameters."));
    }
    let commands = setting
        .values
        .into_iter()
        .map(|(param_id, value)| {
            Command::SetEffectParam(SetEffectParam {
                instance: args.instance_id,
                param_id,
                value,
            })
        })
        .collect();
    let commit = facade
        .apply_batch_with_context(
            Batch::new("Load built-in setting", commands),
            ProjectRevision::new(args.expected_revision),
            context,
        )
        .map_err(map_error)?;
    Ok(json!({
        "revision": commit.revision,
        "history_entry_id": commit.history_entry_id.get(),
        "preset_id": setting.preset_id,
    }))
}

/// Applies an editor preset operation at the observed revision.
pub fn execute(
    facade: &DesktopFacade,
    plugins: &[PluginCatalogEntry],
    dir: &Path,
    instance: InstanceId,
    revision: u64,
    request: Value,
) -> Result<Value, String> {
    let state = facade.plugin_editor_state(instance)?;
    if revision != state.revision {
        return Err("Stale plugin revision".into());
    }
    run(facade, plugins, dir, state, request).map_err(|_| "Plugin setting unavailable".to_owned())
}

fn run(
    facade: &DesktopFacade,
    plugins: &[PluginCatalogEntry],
    dir: &Path,
    state: PluginEditorState,
    request: Value,
) -> ToolResult<Value> {
    let builtin = state.plugin_id.backend == PluginBackendKind::BuiltIn;
    let plugin_id = canonical_plugin_id(
        &crate::agent_music_operations::qualified_id(&state.plugin_id),
        plugins,
    )?;
    if !builtin
        && !matches!(
            state.plugin_id.backend,
            PluginBackendKind::Au | PluginBackendKind::Vst3
        )
    {
        return Err(invalid("instance_id", "Unsupported plug-in."));
    }
    let instance_id = state.instance_id;
    let expected_revision = state.revision;
    let context = crate::facade::ui_batch_context(float_core::PermissionLevel::ExecuteSafe, false)
        .with_source(float_core::ActionSource::Ui);
    match decode(request)? {
        Request::List { .. } if builtin => {
            let presets: Vec<_> = read(dir)?
                .into_iter()
                .filter(|p| p.plugin_id == plugin_id)
                .collect();
            Ok(json!({"presets":presets}))
        }
        Request::List { offset } => {
            if !plugins
                .iter()
                .any(|p| plugin_ids_match(&p.id, &plugin_id) && p.available && p.enabled)
            {
                return Err(invalid("plugin", "Missing plug-in."));
            }
            let mut page = list(
                plugins,
                dir,
                ListArgs {
                    plugin: Some(plugin_id.clone()),
                    query: None,
                    limit: Some(MAX_LIMIT),
                    offset: Some(offset),
                },
            )?;
            // Agent name searches are case-insensitive. AU identity is not.
            if let Some(rows) = page["presets"].as_array_mut() {
                rows.retain(|row| {
                    row["plugin_id"]
                        .as_str()
                        .is_some_and(|id| plugin_ids_match(id, &plugin_id))
                });
            }
            Ok(json!({"presets": page["presets"], "next_offset":page["next_offset"]}))
        }
        Request::Save {
            name,
            partner,
            replace,
            is_default,
        } => {
            let name = name.trim().to_owned();
            if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
                return Err(invalid("name", "Invalid name."));
            }
            if !builtin {
                if !partner || replace.is_some() || is_default {
                    return Err(invalid(
                        "name",
                        "External sounds are shared and cannot be replaced.",
                    ));
                }
                return save(
                    facade,
                    plugins,
                    dir,
                    SaveArgs {
                        instance_id,
                        name,
                        expected_revision,
                    },
                    context,
                );
            }
            if state.parameters.is_empty() {
                return Err(invalid("instance_id", "No parameters."));
            }
            let values = state
                .parameters
                .into_iter()
                .map(|p| (p.id, p.value))
                .collect();
            publish(
                dir,
                Setting {
                    preset_id: format!("builtin:{}", uuid::Uuid::new_v4()),
                    plugin_id,
                    name,
                    partner: partner && !is_default,
                    is_default,
                    values,
                },
                replace,
            )
        }
        Request::Load { preset_id } => {
            let args = LoadArgs {
                instance_id,
                expected_revision,
                preset_id,
            };
            if builtin {
                load_builtin(facade, dir, args, context, false)
            } else {
                load(facade, plugins, dir, args, context)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
    use crate::runtime::AudioMode;
    use float_core::{AddTrack, InsertEffect, PermissionLevel, TrackId, TrackKind};

    #[test]
    fn builtin_setting_load_returns_its_committed_history_entry() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let booted = boot_runtime(
            &BootOptions {
                project_dir: dir.path().join("preset.floatproj"),
                force_new: true,
                app_version: "preset-history-test".into(),
                config_dir: config.clone(),
                work_root: dir.path().join("work"),
                audio: AudioMode::Null,
                plugin_catalog: None,
            },
            &NonInteractivePrompter::default(),
        )
        .unwrap();
        let facade = &booted.facade;
        let track = TrackId::from_uuid(uuid::Uuid::new_v4());
        let instance_id = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let plugin_id = "builtin:float.synth";
        let setup = facade
            .apply_batch(Batch::new(
                "Add synth",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Midi,
                        name: "Synth".into(),
                    }),
                    Command::InsertEffect(InsertEffect {
                        track,
                        instance: instance_id,
                        plugin_id: plugin_id.into(),
                        at: 0,
                    }),
                ],
            ))
            .unwrap();
        let editor = facade.plugin_editor_state(instance_id).unwrap();
        let mut values: BTreeMap<_, _> = editor
            .parameters
            .iter()
            .map(|p| (p.id.clone(), p.value))
            .collect();
        let changed = editor
            .parameters
            .iter()
            .find(|p| p.value > p.minimum)
            .unwrap();
        values.insert(changed.id.clone(), changed.minimum);
        let preset_id = format!("builtin:{}", uuid::Uuid::new_v4());
        publish(
            &config,
            Setting {
                preset_id: preset_id.clone(),
                plugin_id: plugin_id.into(),
                name: "History test".into(),
                partner: true,
                is_default: false,
                values,
            },
            None,
        )
        .unwrap();

        let result = load_builtin(
            facade,
            &config,
            LoadArgs {
                instance_id,
                expected_revision: setup.revision,
                preset_id: preset_id.clone(),
            },
            crate::facade::ui_batch_context(PermissionLevel::ExecuteSafe, false),
            true,
        )
        .unwrap();
        let state = facade.query_state().unwrap();
        let entry = &state.history[0];
        assert_ne!(entry.history_entry_id, setup.history_entry_id);
        assert_eq!(
            result["history_entry_id"],
            json!(entry.history_entry_id.get())
        );
        assert_eq!(result["revision"], json!(state.revision));
        assert_eq!(result["preset_id"], json!(preset_id));
        assert_eq!(state.revision, setup.revision + 1);
    }
}
