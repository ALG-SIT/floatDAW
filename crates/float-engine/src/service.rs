//! v3 §2 Engine Service: CommandBus commit, compile, publish, import, and save.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use float_core::{
    Actor, AddMediaAsset, ApplyBatchResult, ApplyContext, ApplyMode, Batch, Command, CommandBus,
    CommandError, CommandPolicy, CommitResult, Draft, HistoryEntry, HistoryMoveResult, MediaId,
    Project, ProjectRevision, Timestamp,
};
use float_media::{ImportedMedia, MediaError, MediaImportService};
use thiserror::Error;

use crate::{
    BlockEvent, EventQueueError, GraphCompileError, GraphCompiler, PlaybackMedia, PlaybackRuntime,
    RtEventSender, RtProcessor, RuntimeMetrics, RuntimeShutdownError, TransportControl,
};

/// Integrated Phase 0 Service error.
#[derive(Debug, Error)]
pub enum EngineServiceError {
    /// Float Core rejected the transaction.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// The committed snapshot could not produce a playable graph.
    #[error(transparent)]
    Graph(#[from] GraphCompileError),
    /// Media import failed before Core registration.
    #[error(transparent)]
    Media(#[from] MediaError),
    /// Atomic project save failed.
    #[error(transparent)]
    Save(#[from] float_persist::SaveError),
    /// Runtime shutdown ordering was violated.
    #[error(transparent)]
    RuntimeShutdown(#[from] RuntimeShutdownError),
    /// `apply_batch` requires an execute context; proposals remain Core-owned.
    #[error("EngineService apply_batch requires ApplyMode::Execute")]
    ExecuteContextRequired,
    /// Event validation or queueing failed.
    #[error(transparent)]
    Event(#[from] EventQueueError),
}

/// v3 §6.2 immutable state returned to read-only Tool API queries.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineSnapshot {
    project: Project,
    revision: ProjectRevision,
    history: Vec<HistoryEntry>,
    history_cursor: usize,
}

impl EngineSnapshot {
    /// Returns the current immutable project snapshot.
    pub const fn project(&self) -> &Project {
        &self.project
    }

    /// Returns the current committed project revision.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns committed history entries in oldest-first order.
    pub fn history(&self) -> &[HistoryEntry] {
        &self.history[..self.history_cursor]
    }

    /// Returns whether one applied history entry can be undone.
    pub const fn can_undo(&self) -> bool {
        self.history_cursor > 0
    }

    /// Returns whether one retained history entry can be redone.
    pub fn can_redo(&self) -> bool {
        self.history_cursor < self.history.len()
    }
}

/// v3 §2 control/Service-side owner of project state and graph publication.
///
/// The type is intended to live on the Audio Service thread. The CPAL callback owns
/// only the detached `RtProcessor`.
pub struct EngineService {
    bus: CommandBus,
    compiler: GraphCompiler,
    media: PlaybackMedia,
    runtime: PlaybackRuntime,
    next_generation: u64,
}

impl EngineService {
    /// Compiles an initial snapshot and constructs its Service/RT runtime.
    pub fn new(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        let compiler = GraphCompiler::new();
        let initial = compiler.compile(bus.project(), &media, 0)?;
        Ok(Self {
            bus,
            compiler,
            media,
            runtime: PlaybackRuntime::new(initial, event_capacity),
            next_generation: 1,
        })
    }

    /// Returns the current immutable project snapshot.
    pub fn project(&self) -> &float_core::Project {
        self.bus.project()
    }

    /// Returns the current committed revision.
    pub const fn revision(&self) -> ProjectRevision {
        self.bus.revision()
    }

    /// Copies the structurally shared project and retained history for Tool API reads.
    pub fn snapshot(&self) -> EngineSnapshot {
        EngineSnapshot {
            project: self.bus.project().clone(),
            revision: self.bus.revision(),
            history: self.bus.history().to_vec(),
            history_cursor: self.bus.history_cursor(),
        }
    }

    /// Returns runtime-only transport control.
    pub fn transport(&self) -> TransportControl {
        self.runtime.transport()
    }

    /// Returns the Service-side preallocated event producer.
    pub fn event_sender(&mut self) -> &mut RtEventSender {
        self.runtime.event_sender()
    }

    /// Detaches the one RT processor that an output backend callback owns.
    pub fn take_rt_processor(&mut self) -> Option<RtProcessor> {
        self.runtime.take_rt_processor()
    }

    /// Prevalidates a transaction against a playable draft, then commits and publishes it.
    pub fn apply_batch(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        if context.mode() != ApplyMode::Execute {
            return Err(EngineServiceError::ExecuteContextRequired);
        }
        let proposal_context = ApplyContext::propose(
            context.actor().clone(),
            context.timestamp(),
            context.policy().clone(),
        )
        .with_confirmation(context.confirmed());
        let ApplyBatchResult::Proposed(draft) = self.bus.apply_batch(batch, proposal_context)?
        else {
            unreachable!("propose context must return a draft");
        };
        let graph = self
            .compiler
            .compile(draft.project(), &self.media, self.next_generation)?;
        let result = self.bus.commit_draft(draft, context)?;
        self.runtime.publish(graph);
        self.next_generation = self.next_generation.saturating_add(1);
        Ok(result)
    }

    /// Validates and compiles a proposal without committing project state.
    pub fn propose_batch(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<Draft, EngineServiceError> {
        if context.mode() != ApplyMode::Propose {
            return Err(EngineServiceError::ExecuteContextRequired);
        }
        let ApplyBatchResult::Proposed(draft) = self.bus.apply_batch(batch, context)? else {
            unreachable!("propose context must return a draft");
        };
        self.compiler
            .compile(draft.project(), &self.media, self.next_generation)?;
        Ok(draft)
    }

    /// Applies a batch only while the Service-owned revision matches a draft base.
    pub fn apply_batch_at_revision(
        &mut self,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        if self.bus.revision() != expected_revision {
            return Err(CommandError::StaleDraft {
                base: expected_revision.get(),
                current: self.bus.revision().get(),
            }
            .into());
        }
        self.apply_batch(batch, context)
    }

    /// Imports a WAV, registers its `MediaAsset` through CommandBus, and retains its proxy.
    pub fn import_wav(
        &mut self,
        importer: &MediaImportService,
        source: impl AsRef<Path>,
        media_id: MediaId,
        context: ApplyContext,
    ) -> Result<ImportedMedia, EngineServiceError> {
        let imported = importer.import_wav(source, media_id)?;
        self.media.insert(media_id, imported.buffer().clone());
        let result = self.apply_batch(
            Batch::new(
                "Import WAV",
                vec![Command::AddMediaAsset(AddMediaAsset {
                    asset: imported.asset().clone(),
                })],
            ),
            context,
        );
        if let Err(error) = result {
            self.media.remove(&media_id);
            return Err(error);
        }
        Ok(imported)
    }

    /// Registers imported playback media and commits its caller-built project batch atomically.
    pub fn apply_imported_media(
        &mut self,
        imported: ImportedMedia,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        let media_id = imported.asset().id();
        self.media.insert(media_id, imported.buffer().clone());
        match self.apply_batch(batch, context) {
            Ok(result) => Ok(result),
            Err(error) => {
                self.media.remove(&media_id);
                Err(error)
            }
        }
    }

    /// Applies one snapshot undo only after the candidate graph compiles.
    pub fn undo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceError> {
        let mut candidate = self.bus.clone();
        let result = candidate.undo(policy, confirmed)?;
        let graph =
            self.compiler
                .compile(candidate.project(), &self.media, self.next_generation)?;
        self.bus = candidate;
        self.runtime.publish(graph);
        self.next_generation = self.next_generation.saturating_add(1);
        Ok(result)
    }

    /// Applies one snapshot redo only after the candidate graph compiles.
    pub fn redo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceError> {
        let mut candidate = self.bus.clone();
        let result = candidate.redo(policy, confirmed)?;
        let graph =
            self.compiler
                .compile(candidate.project(), &self.media, self.next_generation)?;
        self.bus = candidate;
        self.runtime.publish(graph);
        self.next_generation = self.next_generation.saturating_add(1);
        Ok(result)
    }

    /// Adds or replaces one already loaded project-rate proxy before recompilation.
    pub fn register_playback_media(&mut self, media_id: MediaId, buffer: float_media::MediaBuffer) {
        self.media.insert(media_id, buffer);
    }

    /// Runs deferred graph reclamation from the Service thread.
    pub fn collect_retired(&mut self) {
        self.runtime.collect_retired();
    }

    /// Returns current graph publication/reclamation counters.
    pub fn runtime_metrics(&self) -> RuntimeMetrics {
        self.runtime.metrics()
    }

    /// Saves the current CommandBus snapshot and revision through float-persist.
    pub fn save_project(
        &self,
        project_dir: impl AsRef<Path>,
        app_version: &str,
    ) -> Result<float_persist::SaveResult, EngineServiceError> {
        Ok(float_persist::save_project(
            project_dir,
            self.bus.project(),
            self.bus.revision(),
            app_version,
        )?)
    }

    /// Returns decimated min/max peak pairs as raw f32 bytes for the given media and range.
    ///
    /// Phase 0 note: decimation runs on the memory-resident proxy buffer on-demand.
    /// Peak pyramid (.fpk) caching is a Phase 1 task.
    pub fn query_peaks(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Option<Vec<u8>> {
        let buffer = self.media.get(&media_id)?;
        let channels = usize::from(buffer.channels());
        let ch = usize::from(channel);
        if ch >= channels {
            return None;
        }
        let total = buffer.frames();
        let start = start_frame as usize;
        let end = (end_frame as usize).min(total);
        let bins = bins as usize;
        if bins == 0 {
            return Some(Vec::new());
        }
        if start >= end {
            let zeros = vec![0u8; bins * 8];
            return Some(zeros);
        }
        let frame_count = end - start;
        let samples = buffer.samples();
        let mut result = Vec::with_capacity(bins * 8);
        for bin in 0..bins {
            let bin_start = start + bin * frame_count / bins;
            let bin_end = (start + (bin + 1) * frame_count / bins).max(bin_start + 1).min(end);
            let mut min_val = f32::INFINITY;
            let mut max_val = f32::NEG_INFINITY;
            for frame in bin_start..bin_end {
                let s = samples[frame * channels + ch];
                if s < min_val { min_val = s; }
                if s > max_val { max_val = s; }
            }
            if min_val == f32::INFINITY { min_val = 0.0; max_val = 0.0; }
            result.extend_from_slice(&min_val.to_le_bytes());
            result.extend_from_slice(&max_val.to_le_bytes());
        }
        Some(result)
    }

    /// Performs ordered final graph retirement after the detached RT processor is dropped.
    pub fn shutdown(self) -> Result<RuntimeMetrics, EngineServiceError> {
        Ok(self.runtime.shutdown()?)
    }
}

/// Convenience constructor for a user-originated execute context.
pub fn service_user_context(timestamp: i64, policy: CommandPolicy) -> ApplyContext {
    ApplyContext::execute(Actor::User, Timestamp::new(timestamp), policy)
}

/// Failures in the dedicated v3 §2 Audio Service thread façade.
#[derive(Debug, Error)]
pub enum EngineServiceThreadError {
    /// The service's single RT processor had already been detached.
    #[error("EngineService RT processor was already detached")]
    RtAlreadyDetached,
    /// The Service request or response channel disconnected.
    #[error("Audio Service thread disconnected")]
    Disconnected,
    /// The Service thread panicked during shutdown.
    #[error("Audio Service thread panicked")]
    Panicked,
    /// The underlying Service operation failed.
    #[error(transparent)]
    Service(#[from] EngineServiceError),
}

enum ServiceRequest {
    Snapshot {
        response: mpsc::SyncSender<EngineSnapshot>,
    },
    Propose {
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<Draft, EngineServiceError>>,
    },
    Apply {
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    ApplyAtRevision {
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    Import {
        importer: MediaImportService,
        source: PathBuf,
        media_id: MediaId,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<ImportedMedia, EngineServiceError>>,
    },
    ApplyImported {
        imported: ImportedMedia,
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    Undo {
        policy: CommandPolicy,
        confirmed: bool,
        response: mpsc::SyncSender<Result<HistoryMoveResult, EngineServiceError>>,
    },
    Redo {
        policy: CommandPolicy,
        confirmed: bool,
        response: mpsc::SyncSender<Result<HistoryMoveResult, EngineServiceError>>,
    },
    SendEvent {
        block_frames: u32,
        event: BlockEvent,
        response: mpsc::SyncSender<Result<(), EventQueueError>>,
    },
    Save {
        project_dir: PathBuf,
        app_version: String,
        response: mpsc::SyncSender<Result<float_persist::SaveResult, EngineServiceError>>,
    },
    QueryPeaks {
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
        response: mpsc::SyncSender<Option<Vec<u8>>>,
    },
    Collect,
    Shutdown {
        response: mpsc::SyncSender<Result<RuntimeMetrics, EngineServiceError>>,
    },
}

/// Dedicated v3 §2 Audio Service thread façade.
///
/// `spawn` detaches the single `RtProcessor` before moving `EngineService` to its
/// control thread. Call `shutdown` only after the backend stream owning that processor
/// has been dropped, preserving the v3.2 §2 retire sequence.
pub struct EngineServiceThread {
    requests: mpsc::Sender<ServiceRequest>,
    join: Option<JoinHandle<()>>,
    transport: TransportControl,
}

impl EngineServiceThread {
    /// Starts a dedicated Service thread and returns its detached RT processor.
    pub fn spawn(
        mut service: EngineService,
    ) -> Result<(Self, RtProcessor), EngineServiceThreadError> {
        let rt = service
            .take_rt_processor()
            .ok_or(EngineServiceThreadError::RtAlreadyDetached)?;
        let transport = service.transport();
        let (requests, receiver) = mpsc::channel();
        let join = thread::Builder::new()
            .name("float-audio-service".to_owned())
            .spawn(move || service_thread_loop(service, receiver))
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok((
            Self {
                requests,
                join: Some(join),
                transport,
            },
            rt,
        ))
    }

    /// Returns runtime-only transport control shared with RT.
    pub fn transport(&self) -> TransportControl {
        self.transport.clone()
    }

    /// Returns a structurally shared project/history snapshot from the Service thread.
    pub fn snapshot(&self) -> Result<EngineSnapshot, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Snapshot { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Produces a compiled, uncommitted draft on the Service thread.
    pub fn propose_batch(
        &self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<Draft, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Propose {
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Commits a batch and waits for graph publication on the Service thread.
    pub fn apply_batch(
        &self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Apply {
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Commits only if the Service revision still matches the proposal base revision.
    pub fn apply_batch_at_revision(
        &self,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyAtRevision {
                batch,
                expected_revision,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Imports and registers one WAV on the Service thread.
    pub fn import_wav(
        &self,
        importer: MediaImportService,
        source: impl Into<PathBuf>,
        media_id: MediaId,
        context: ApplyContext,
    ) -> Result<ImportedMedia, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Import {
                importer,
                source: source.into(),
                media_id,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Registers imported media and commits one prevalidated project batch.
    pub fn apply_imported_media(
        &self,
        imported: ImportedMedia,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyImported {
                imported,
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Applies one snapshot undo on the Service thread.
    pub fn undo(
        &self,
        policy: CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Undo {
                policy,
                confirmed,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Applies one snapshot redo on the Service thread.
    pub fn redo(
        &self,
        policy: CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Redo {
                policy,
                confirmed,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Enqueues one validated sample-offset event from the Service thread.
    pub fn send_event(
        &self,
        block_frames: u32,
        event: BlockEvent,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::SendEvent {
                block_frames,
                event,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?
            .map_err(EngineServiceError::from)?;
        Ok(())
    }

    /// Saves the current committed snapshot from the Service thread.
    pub fn save_project(
        &self,
        project_dir: impl Into<PathBuf>,
        app_version: impl Into<String>,
    ) -> Result<float_persist::SaveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Save {
                project_dir: project_dir.into(),
                app_version: app_version.into(),
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Returns decimated min/max peak bytes for the given media range.
    pub fn query_peaks(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Result<Option<Vec<u8>>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryPeaks {
                media_id,
                channel,
                start_frame,
                end_frame,
                bins,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Asks the Service thread to run deferred collection without blocking for a response.
    pub fn collect_retired(&self) -> Result<(), EngineServiceThreadError> {
        self.requests
            .send(ServiceRequest::Collect)
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Stops the Service thread after the backend stream/RT processor has been dropped.
    pub fn shutdown(mut self) -> Result<RuntimeMetrics, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Shutdown { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        let metrics = result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??;
        if self
            .join
            .take()
            .expect("Service thread join handle must exist")
            .join()
            .is_err()
        {
            return Err(EngineServiceThreadError::Panicked);
        }
        Ok(metrics)
    }
}

impl Drop for EngineServiceThread {
    fn drop(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        let (response, result) = mpsc::sync_channel(1);
        if self
            .requests
            .send(ServiceRequest::Shutdown { response })
            .is_ok()
        {
            let _ = result.recv();
        }
        let _ = join.join();
    }
}

fn service_thread_loop(mut service: EngineService, requests: mpsc::Receiver<ServiceRequest>) {
    while let Ok(request) = requests.recv() {
        match request {
            ServiceRequest::Snapshot { response } => {
                let _ = response.send(service.snapshot());
            }
            ServiceRequest::Propose {
                batch,
                context,
                response,
            } => {
                let _ = response.send(service.propose_batch(batch, context));
            }
            ServiceRequest::Apply {
                batch,
                context,
                response,
            } => {
                let _ = response.send(service.apply_batch(batch, context));
            }
            ServiceRequest::ApplyAtRevision {
                batch,
                expected_revision,
                context,
                response,
            } => {
                let _ = response.send(service.apply_batch_at_revision(
                    batch,
                    expected_revision,
                    context,
                ));
            }
            ServiceRequest::Import {
                importer,
                source,
                media_id,
                context,
                response,
            } => {
                let _ = response.send(service.import_wav(&importer, source, media_id, context));
            }
            ServiceRequest::ApplyImported {
                imported,
                batch,
                context,
                response,
            } => {
                let _ = response.send(service.apply_imported_media(imported, batch, context));
            }
            ServiceRequest::Undo {
                policy,
                confirmed,
                response,
            } => {
                let _ = response.send(service.undo(&policy, confirmed));
            }
            ServiceRequest::Redo {
                policy,
                confirmed,
                response,
            } => {
                let _ = response.send(service.redo(&policy, confirmed));
            }
            ServiceRequest::SendEvent {
                block_frames,
                event,
                response,
            } => {
                let _ = response.send(service.event_sender().send(block_frames, event));
            }
            ServiceRequest::Save {
                project_dir,
                app_version,
                response,
            } => {
                let _ = response.send(service.save_project(project_dir, &app_version));
            }
            ServiceRequest::QueryPeaks {
                media_id,
                channel,
                start_frame,
                end_frame,
                bins,
                response,
            } => {
                let _ = response.send(service.query_peaks(media_id, channel, start_frame, end_frame, bins));
            }
            ServiceRequest::Collect => service.collect_retired(),
            ServiceRequest::Shutdown { response } => {
                let _ = response.send(service.shutdown());
                return;
            }
        }
    }
    let _ = service.shutdown();
}
