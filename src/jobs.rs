use crate::native;
use explorer::fs::{self, Change};
#[cfg(not(test))]
use explorer::trash::History;
use explorer::trash::Item as TrashItem;
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
};
fn remember_trash(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    #[cfg(not(test))]
    {
        History::remember_saved(from, to)
    }
    #[cfg(test)]
    {
        let _ = (from, to);
        Ok(())
    }
}
#[derive(Clone)]
pub enum Job {
    RestoreTrash {
        items: Vec<TrashItem>,
        destination: Option<PathBuf>,
    },
    DeleteTrash(Vec<TrashItem>),
    Transfer {
        paths: Vec<PathBuf>,
        destination: PathBuf,
        cut: bool,
    },
    Trash(Vec<PathBuf>),
    Create {
        parent: PathBuf,
        name: String,
        directory: bool,
    },
    Rename {
        path: PathBuf,
        name: String,
    },
    Compress(Vec<PathBuf>),
    Undo(Vec<Change>),
    BatchRename(Vec<explorer::batch::Rename>),
}
impl Job {
    /// Paths potentially changed, including incomplete/cancelled operations and undo.
    pub fn affected_paths(&self) -> Vec<PathBuf> {
        match self {
            Self::Transfer {
                paths,
                destination,
                cut,
            } => paths
                .iter()
                .flat_map(|path| {
                    let target = destination.join(path.file_name().unwrap_or_default());
                    std::iter::once(target).chain(cut.then(|| path.clone()))
                })
                .collect(),
            Self::Trash(paths) => paths.clone(),
            Self::DeleteTrash(items) => items.iter().map(|item| item.path.clone()).collect(),
            Self::RestoreTrash { items, destination } => items
                .iter()
                .flat_map(|item| {
                    let target = destination
                        .as_ref()
                        .map(|directory| {
                            directory.join(
                                item.original
                                    .as_ref()
                                    .unwrap_or(&item.path)
                                    .file_name()
                                    .unwrap_or_default(),
                            )
                        })
                        .or(item.original.clone());
                    std::iter::once(item.path.clone()).chain(target)
                })
                .collect(),
            Self::Create { parent, name, .. } => vec![parent.join(name)],
            Self::Rename { path, name } => vec![path.clone(), path.with_file_name(name)],
            Self::Undo(records) => records
                .iter()
                .flat_map(|record| {
                    std::iter::once(record.current.clone()).chain(record.original.clone())
                })
                .collect(),
            Self::BatchRename(plan) => plan
                .iter()
                .flat_map(|item| [item.from.clone(), item.to.clone()])
                .collect(),
            // Successful compression records the actual exclusive output path.
            Self::Compress(_) => vec![],
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictAction {
    Replace,
    Skip,
    KeepBoth,
}
#[derive(Clone, Copy)]
pub struct ConflictChoice {
    pub action: ConflictAction,
    pub all: bool,
}
pub struct Control {
    pub cancel: Arc<AtomicBool>,
    pub paused: AtomicBool,
    pub interactive: bool,
}
impl Control {
    pub fn new(cancel: Arc<AtomicBool>, interactive: bool) -> Self {
        Self {
            cancel,
            paused: AtomicBool::new(false),
            interactive,
        }
    }
    fn checkpoint(&self) -> bool {
        while self.paused.load(Ordering::Relaxed) && !self.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        !self.cancel.load(Ordering::Relaxed)
    }
}
pub enum JobEvent {
    Conflict {
        source: PathBuf,
        target: PathBuf,
        reply: Sender<ConflictChoice>,
    },
    Progress {
        label: String,
        bytes: u64,
    },
    Done {
        changes: Vec<Change>,
        errors: Vec<String>,
        summary: String,
        remaining_undo: Option<Vec<Change>>,
        remaining_cut: Option<Vec<PathBuf>>,
        retry: Option<Job>,
    },
}
#[allow(dead_code)]
pub fn run(job: Job, cancel: Arc<AtomicBool>, tx: Sender<JobEvent>) {
    run_controlled(job, Arc::new(Control::new(cancel, false)), tx)
}
pub fn run_controlled(job: Job, control: Arc<Control>, tx: Sender<JobEvent>) {
    let cancel = control.cancel.clone();
    let mut changes = vec![];
    let mut errors = vec![];
    let mut bytes = 0;
    let mut remaining = None;
    let mut remaining_cut = None;
    let mut completed_cut = HashSet::new();
    let mut permanent_deletions = 0;
    let mut replacement_backups = 0usize;
    let mut retry = None;
    let mut progress = |n| {
        control.checkpoint();
        bytes += n;
        let _ = tx.send(JobEvent::Progress {
            label: "Transferring files".into(),
            bytes,
        });
    };
    let result: std::io::Result<()> = match job {
        Job::RestoreTrash { items, destination } => {
            for item in items {
                if !control.checkpoint() {
                    errors.push("Restore cancelled".into());
                    break;
                }
                let target = destination
                    .as_ref()
                    .map(|directory| {
                        directory.join(
                            item.original
                                .as_ref()
                                .unwrap_or(&item.path)
                                .file_name()
                                .unwrap_or_default(),
                        )
                    })
                    .or(item.original.clone());
                let Some(target) = target else {
                    errors.push(format!(
                        "{}: original location is unknown; use Restore to…",
                        item.path.display()
                    ));
                    continue;
                };
                match item
                    .restore(&target, &cancel, &mut progress)
                    .and_then(|()| Change::moved(item.path.clone(), target))
                {
                    Ok(change) => changes.push(change),
                    Err(error) => errors.push(format!("{}: {error}", item.path.display())),
                }
            }
            Ok(())
        }
        Job::DeleteTrash(items) => {
            for item in items {
                if !control.checkpoint() {
                    errors.push("Permanent deletion cancelled".into());
                    break;
                }
                match item.delete_permanently() {
                    Ok(()) => permanent_deletions += 1,
                    Err(error) => errors.push(format!("{}: {error}", item.path.display())),
                }
            }
            Ok(())
        }
        Job::Transfer {
            paths,
            destination,
            cut,
        } => {
            let mut failed = Vec::new();
            let mut policy = None;
            if cut {
                remaining_cut = Some(paths.clone());
            }
            let mut sources = paths.into_iter();
            while let Some(path) = sources.next() {
                if !control.checkpoint() {
                    errors.push("Cancelled. Completed items were kept.".into());
                    failed.push(path);
                    failed.extend(sources);
                    break;
                }
                if cut
                    && std::fs::canonicalize(&destination).is_ok_and(|dest| {
                        path.parent()
                            .and_then(|p| std::fs::canonicalize(p).ok())
                            .as_ref()
                            == Some(&dest)
                    })
                {
                    continue;
                }
                let name = path.file_name().unwrap_or_default();
                let mut target = destination.join(name);
                let mut backup = None;
                let result = (|| -> std::io::Result<Option<Change>> {
                    let exists = match std::fs::symlink_metadata(&target) {
                        Ok(_) => true,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                        Err(e) => return Err(e),
                    };
                    if exists {
                        let existing_identity = fs::Identity::read(&target)?;
                        let action = if target == path || !control.interactive {
                            ConflictAction::KeepBoth
                        } else if let Some(action) = policy {
                            action
                        } else {
                            let (reply, rx) = mpsc::channel();
                            tx.send(JobEvent::Conflict {
                                source: path.clone(),
                                target: target.clone(),
                                reply,
                            })
                            .map_err(|_| std::io::Error::other("Transfer window closed"))?;
                            let choice = loop {
                                if !control.checkpoint() {
                                    return Err(std::io::Error::new(
                                        std::io::ErrorKind::Interrupted,
                                        "Transfer cancelled",
                                    ));
                                }
                                match rx.recv_timeout(std::time::Duration::from_millis(80)) {
                                    Ok(choice) => break choice,
                                    Err(RecvTimeoutError::Timeout) => {}
                                    Err(_) => {
                                        return Err(std::io::Error::other(
                                            "Conflict decision was cancelled",
                                        ));
                                    }
                                }
                            };
                            if choice.all {
                                policy = Some(choice.action);
                            }
                            choice.action
                        };
                        match action {
                            ConflictAction::Skip => return Ok(None),
                            ConflictAction::KeepBoth => {
                                target = fs::unique_path(&destination, name, &cancel)?
                            }
                            ConflictAction::Replace => {
                                if !existing_identity.matches(&target) {
                                    return Err(std::io::Error::other(
                                        "The destination changed while you reviewed the conflict. Retry to review it again.",
                                    ));
                                }
                                fs::validate_transfer(&path, &target)?;
                                let source = std::fs::canonicalize(&path)?;
                                if std::fs::symlink_metadata(&target)?.is_dir()
                                    && source.starts_with(std::fs::canonicalize(&target)?)
                                {
                                    return Err(std::io::Error::other(
                                        "Cannot replace a folder that contains the source.",
                                    ));
                                }
                                let old = native::trash(&target)?;
                                if let Err(error) = remember_trash(&target, &old) {
                                    errors.push(format!(
                                        "Could not save replaced item's restore location: {error}"
                                    ));
                                }
                                backup = Some(Change::moved(target.clone(), old)?);
                            }
                        }
                    }
                    fs::validate_transfer(&path, &target)?;
                    if cut {
                        fs::move_item(&path, &target, &cancel, &mut progress)?;
                        completed_cut.insert(path.clone());
                        Change::moved(path.clone(), target.clone()).map(Some)
                    } else {
                        fs::copy(&path, &target, &cancel, &mut progress)?;
                        Change::created(target.clone()).map(Some)
                    }
                })();
                match result {
                    Ok(Some(c)) => {
                        if let Some(backup) = backup.take() {
                            changes.push(backup);
                            replacement_backups += 1;
                        }
                        changes.push(c);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        failed.push(path.clone());
                        errors.push(format!("{}: {e}", path.display()));
                        if let Some(backup) = backup.take() {
                            let restore = backup.original.as_ref().unwrap();
                            let rollback = fs::move_item(
                                &backup.current,
                                restore,
                                &AtomicBool::new(false),
                                |_| {},
                            );
                            if let Err(error) = rollback {
                                errors.push(format!(
                                    "Old destination is recoverable in Trash at {}: {error}",
                                    backup.current.display()
                                ));
                                changes.push(backup);
                                replacement_backups += 1;
                            }
                        }
                    }
                }
            }
            if !failed.is_empty() {
                retry = Some(Job::Transfer {
                    paths: failed,
                    destination,
                    cut,
                });
            }
            Ok(())
        }
        Job::BatchRename(plan) => {
            for item in plan {
                if !control.checkpoint() {
                    errors.push("Batch rename cancelled; completed changes can be undone.".into());
                    break;
                }
                let result = if item.identity.matches(&item.from) {
                    fs::rename_exclusive(&item.from, &item.to)
                        .and_then(|()| Change::moved(item.from.clone(), item.to.clone()))
                } else {
                    Err(std::io::Error::other(
                        "The source changed since preview; review a new plan.",
                    ))
                };
                match result {
                    Ok(change) => changes.push(change),
                    Err(error) => {
                        errors.push(format!("{}: {error}", item.from.display()));
                        break;
                    }
                }
            }
            Ok(())
        }
        Job::Trash(paths) => {
            for path in paths {
                if !control.checkpoint() {
                    errors.push("Cancelled".into());
                    break;
                }
                match native::trash(&path).and_then(|to| {
                    if let Err(error) = remember_trash(&path, &to) {
                        errors.push(format!("Could not save restore location: {error}"));
                    }
                    Change::moved(path.clone(), to)
                }) {
                    Ok(c) => changes.push(c),
                    Err(e) => errors.push(format!("{}: {e}", path.display())),
                }
            }
            Ok(())
        }
        Job::Create {
            parent,
            name,
            directory,
        } => fs::create(&parent, &name, directory)
            .and_then(|p| Change::created(p).map(|c| changes.push(c))),
        Job::Rename { path, name } => {
            fs::rename(&path, &name).and_then(|to| Change::moved(path, to).map(|c| changes.push(c)))
        }
        Job::Compress(paths) => {
            for path in paths {
                if !control.checkpoint() {
                    errors.push("Cancelled".into());
                    break;
                }
                let name = format!(
                    "{}.zip",
                    path.file_name().unwrap_or_default().to_string_lossy()
                );
                let target = fs::unique_path(
                    path.parent().unwrap_or(std::path::Path::new("/")),
                    name.as_ref(),
                    &cancel,
                );
                match target.and_then(|target| {
                    native::compress(&path, &target).and_then(|_| Change::created(target))
                }) {
                    Ok(c) => changes.push(c),
                    Err(e) => errors.push(format!("{}: {e}", path.display())),
                }
            }
            Ok(())
        }
        Job::Undo(mut records) => {
            // Reverse one item at a time. Failed or cancelled records stay on the undo stack.
            let mut failed = vec![];
            while let Some(c) = records.pop() {
                if !control.checkpoint() {
                    records.push(c);
                    break;
                }
                if !c.identity.matches(&c.current) {
                    errors.push(format!(
                        "{} changed identity; undo skipped it.",
                        c.current.display()
                    ));
                    failed.push(c);
                    continue;
                }
                let r = if let Some(original) = &c.original {
                    fs::move_item(&c.current, original, &cancel, &mut progress).map(|()| {
                        if explorer::trash::roots().iter().any(|root| {
                            original
                                .parent()
                                .and_then(|p| std::fs::canonicalize(p).ok())
                                == std::fs::canonicalize(root).ok()
                        }) {
                            if let Err(error) = remember_trash(&c.current, original) {
                                errors.push(format!("Could not save restore location: {error}"));
                            }
                        }
                    })
                } else {
                    native::trash(&c.current).map(|to| {
                        if let Err(error) = remember_trash(&c.current, &to) {
                            errors.push(format!("Could not save restore location: {error}"));
                        }
                    })
                };
                if let Err(e) = r {
                    errors.push(format!("{}: {e}", c.current.display()));
                    failed.push(c);
                }
            }
            failed.reverse();
            records.extend(failed);
            remaining = Some(records);
            Ok(())
        }
    };
    if let Err(e) = result {
        errors.push(e.to_string());
    }
    let summary = if remaining.is_some() {
        if errors.is_empty() {
            "Undo complete".into()
        } else {
            "Some items could not be undone".into()
        }
    } else {
        format!(
            "{} item{} completed",
            changes.len() + permanent_deletions - replacement_backups,
            if changes.len() + permanent_deletions - replacement_backups == 1 {
                ""
            } else {
                "s"
            }
        )
    };
    if let Some(pending) = &mut remaining_cut {
        pending.retain(|path| !completed_cut.contains(path));
    }
    let _ = tx.send(JobEvent::Done {
        changes,
        errors,
        summary,
        remaining_undo: remaining,
        remaining_cut,
        retry,
    });
}
