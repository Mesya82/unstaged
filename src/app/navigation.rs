use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui_kit::{
    component::{
        WindowExt as _,
        diff::{DiffFile, DiffLinePosition, DiffSide, DiffState},
    },
    *,
};

use crate::{
    languages::{
        Catalog, Definition, Origin, Project, Session, find_project, has_navigation,
        source_position,
    },
    repository::{Change, OUTDATED, Repository, Result},
};

use super::{
    Review,
    diff::{DiffSnapshot, FileDiff, highlight, load_diff},
};

const LANGUAGE_IDLE: Duration = Duration::from_secs(120);
type LanguageWorker = Arc<Mutex<VecDeque<(Instant, Session)>>>;

#[derive(Clone)]
struct NavigationScope {
    directory: PathBuf,
    distro: Option<String>,
    generation: u64,
}

impl NavigationScope {
    fn new(repo: &Repository, generation: u64) -> Self {
        Self {
            directory: repo.directory.clone(),
            distro: repo.distro.clone(),
            generation,
        }
    }

    fn matches(&self, directory: &Path, distro: Option<&str>, generation: u64) -> bool {
        self.directory == directory
            && self.distro.as_deref() == distro
            && self.generation == generation
    }
}

struct NavigationApproval {
    scope: NavigationScope,
    enabled: Mutex<bool>,
}

impl NavigationApproval {
    fn new(scope: NavigationScope) -> Self {
        Self {
            scope,
            enabled: Mutex::new(true),
        }
    }

    fn revoke(&self) {
        *self
            .enabled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
    }

    fn launch<T>(&self, spawn: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        // Hold the approval only across process creation, never the server handshake.
        let enabled = self.enabled.lock().map_err(|_| navigation_disabled())?;
        if !*enabled {
            return Err(navigation_disabled());
        }
        spawn()
    }

    fn check(&self) -> Result<()> {
        self.launch(|| Ok(())).map_err(|error| error.to_string())
    }
}

fn navigation_disabled() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Navigation approval expired for this worktree.",
    )
}

pub(super) struct Source {
    pub(super) position: DiffLinePosition,
    pub(super) view: Entity<DiffState>,
}

pub(super) struct DiffJump {
    previous: FileDiff,
    pub(super) position: DiffLinePosition,
}

struct DefinitionTarget {
    snapshot: Arc<DiffSnapshot>,
    position: DiffLinePosition,
    change_index: Option<usize>,
}

#[derive(Default)]
pub(super) struct Navigation {
    pub(super) jump: Option<DiffJump>,
    pub(super) source: Option<Source>,
    pub(super) message: Option<String>,
    lookup: Option<Task<()>>,
    warmup: Option<Task<()>>,
    approval: Option<Arc<NavigationApproval>>,
    server: LanguageWorker,
    server_idle: Option<Task<()>>,
}

impl Navigation {
    pub(super) fn is_looking_up(&self) -> bool {
        self.lookup.is_some()
    }

    pub(super) fn clear_destination(&mut self) {
        self.lookup = None;
        self.warmup = None;
        self.source = None;
        self.jump = None;
        self.message = None;
    }
}

impl Drop for Navigation {
    fn drop(&mut self) {
        if let Some(approval) = &self.approval {
            approval.revoke();
        }
    }
}

impl Review {
    fn navigation_approval(&self) -> Option<&Arc<NavigationApproval>> {
        let repo = self.worktree.repo.as_ref()?;
        self.navigation.approval.as_ref().filter(|approval| {
            approval.scope.matches(
                &repo.directory,
                repo.distro.as_deref(),
                self.languages.catalog.generation,
            )
        })
    }

    pub(super) fn navigation_enabled(&self) -> bool {
        self.navigation_approval().is_some()
    }

    pub(super) fn revoke_for_worktree(&mut self, repo: &Repository) {
        if self.navigation.approval.as_ref().is_some_and(|approval| {
            !approval.scope.matches(
                &repo.directory,
                repo.distro.as_deref(),
                self.languages.catalog.generation,
            )
        }) {
            self.revoke_navigation();
        }
    }

    pub(super) fn revoke_navigation(&mut self) {
        if let Some(approval) = self.navigation.approval.take() {
            approval.revoke();
        }
        self.navigation.warmup = None;
        self.navigation.lookup = None;
        self.navigation.server_idle = None;
        self.navigation.server = Arc::default();
        self.navigation.message = None;
    }

    pub(super) fn warm_language(&mut self, cx: &mut Context<Self>) {
        self.navigation.warmup = None;
        let Some(approval) = self.navigation_approval().cloned() else {
            return;
        };
        let (Some(repo), Some(current)) = (self.worktree.repo.clone(), &self.diff.current) else {
            return;
        };
        let path = self.worktree.changes[current.index].path.clone();
        let Some(revision) = current.snapshot.revision.clone() else {
            return;
        };
        if self.worktree.is_scanning()
            || self.worktree.stale
            || !has_navigation(&self.languages.catalog, &repo, &path)
        {
            return;
        }
        let languages = self.languages.catalog.clone();
        let server = self.navigation.server.clone();
        self.arm_server_idle(cx);
        self.navigation.warmup = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            let _ = cx
                .background_executor()
                .spawn(async move {
                    let Some(project) = find_project(&languages, &repo, &path, &revision, None)?
                    else {
                        return Ok(());
                    };
                    use_language(&server, &approval, &repo, project, |session| {
                        session
                            .worktree_document(&repo, &path, &revision)
                            .map(|_| ())
                    })
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.navigation.warmup = None;
                view.arm_server_idle(cx);
            });
        }));
    }

    fn arm_server_idle(&mut self, cx: &mut Context<Self>) {
        self.navigation.server_idle = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(LANGUAGE_IDLE).await;
            let _ = view.update(cx, |view, _| view.navigation.server = Arc::default());
        }));
    }

    pub(super) fn go_to_definition(
        &mut self,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.worktree.is_scanning()
            || self.worktree.stale
            || self.diff.pending.is_some()
            || self.navigation.is_looking_up()
        {
            return;
        }
        let (Some(repo), Some(current)) = (self.worktree.repo.clone(), &self.diff.current) else {
            return;
        };
        if self.worktree.changes[current.index].path != origin.path
            || !has_navigation(&self.languages.catalog, &repo, &origin.path)
        {
            return;
        }
        let Some(revision) = current.snapshot.revision.clone() else {
            return;
        };
        let Some(approval) = self.navigation_approval().cloned() else {
            self.confirm_navigation(origin, window, cx);
            return;
        };
        let origin_snapshot = current.snapshot.clone();
        let snapshots: Vec<_> = std::iter::once(current)
            .chain(&self.diff.cache)
            .map(|file| (file.index, file.snapshot.clone()))
            .collect();
        let changes = self.worktree.changes.clone();
        let languages = self.languages.catalog.clone();
        let server = self.navigation.server.clone();
        let action = self.git_console.history.action("Go to definition", false);
        let repo = repo.with_git_action(action.clone());
        self.diff.loading = None;
        self.navigation.warmup = None;
        self.arm_server_idle(cx);
        self.navigation.message = None;
        self.worktree.git_failure = None;
        cx.notify();

        self.navigation.lookup = Some(cx.spawn(async move |view, cx| {
            let worker_approval = approval.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(project) =
                        find_project(&languages, &repo, &origin.path, &revision, Some(&origin))?
                    else {
                        return Ok(None);
                    };
                    let definition =
                        use_language(&server, &worker_approval, &repo, project, |session| {
                            let source =
                                session.worktree_document(&repo, &origin.path, &revision)?;
                            let position = source_position(source, &origin)?;
                            session.definition(&repo, position)
                        })?;
                    if repo.source_revision(Path::new(&origin.path))?.as_ref() != Some(&revision) {
                        return Err(OUTDATED.into());
                    }
                    definition
                        .map(|target| {
                            definition_target(&repo, &changes, target, &snapshots, &languages)
                        })
                        .transpose()
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                view.navigation.lookup = None;
                view.arm_server_idle(cx);
                if view.worktree.stale
                    || !view
                        .diff
                        .current
                        .as_ref()
                        .is_some_and(|file| Arc::ptr_eq(&file.snapshot, &origin_snapshot))
                    || !view
                        .navigation_approval()
                        .is_some_and(|current| Arc::ptr_eq(current, &approval))
                {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(Some(target)) => view.show_definition(target, cx),
                    Ok(None) => view.navigation.message = Some("No definition found.".into()),
                    Err(error) => view.show_git_error(error, action.failure_id()),
                }
                cx.notify();
            });
        }));
    }

    fn show_definition(&mut self, target: DefinitionTarget, cx: &mut Context<Self>) {
        self.diff.clear_hunk_position();
        let DefinitionTarget {
            snapshot,
            position,
            change_index,
        } = target;
        if let Some(index) = change_index {
            let Some(previous) = self.diff.current.take() else {
                return;
            };
            let file = self
                .diff
                .cache
                .iter()
                .find(|file| {
                    file.index == index
                        && Arc::ptr_eq(&file.snapshot, &snapshot)
                        && file.view != previous.view
                })
                .cloned()
                .unwrap_or_else(|| self.prepare_file(index, snapshot, cx));
            file.view.update(cx, |diff, cx| {
                diff.set_mode(self.diff.mode, cx);
                diff.scroll_to_line(position.clone(), cx);
            });
            if !file.view.read(cx).has_line(&position) {
                self.navigation.message = Some(format!(
                    "Definition line {} is outside the displayed diff context.",
                    position.line()
                ));
            }
            self.remember(file.clone());
            self.diff.current = Some(file);
            self.sidebar.reveal(index, &self.worktree.changes);
            // shortcut: keep one previous diff, add bounded history if multiple Back steps are needed.
            self.navigation.jump = Some(DiffJump { previous, position });
        } else {
            let view = cx.new(|cx| {
                let mut state = DiffState::new(snapshot.files.clone(), cx);
                state.scroll_to_line(position.clone(), cx);
                state
            });
            cx.observe(&view, |_, _, cx| cx.notify()).detach();
            self.navigation.source = Some(Source { position, view });
        }
    }

    pub(super) fn back_from_definition(&mut self, cx: &mut Context<Self>) {
        self.diff.clear_hunk_position();
        if self.navigation.source.take().is_none()
            && let Some(jump) = self.navigation.jump.take()
        {
            self.diff.mode = jump.previous.view.read(cx).mode();
            self.sidebar
                .reveal(jump.previous.index, &self.worktree.changes);
            self.remember(jump.previous.clone());
            self.diff.current = Some(jump.previous);
            self.navigation.message = None;
        }
        cx.notify();
    }

    fn confirm_navigation(&self, origin: Origin, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(repo), Some(current)) = (&self.worktree.repo, &self.diff.current) else {
            return;
        };
        let snapshot = current.snapshot.clone();
        let scope = NavigationScope::new(repo, self.languages.catalog.generation);
        let host = match repo.distro.as_deref() {
            Some(distro) => format!("inside the {distro} WSL distribution"),
            None if cfg!(windows) => "on Windows".into(),
            None => "on this computer".into(),
        };
        let description = format!(
            "Unstaged can start language servers {host} for {}. These servers can run project code. Approval applies to this worktree and the loaded packs.",
            repo.directory.display(),
        );
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let scope = scope.clone();
            let snapshot = snapshot.clone();
            let origin = origin.clone();
            let view = view.clone();
            alert
                .confirm()
                .title("Allow code navigation?")
                .description(description.clone())
                .ok_text("Allow and jump")
                .on_ok(move |_, window, cx| {
                    let _ = view.update(cx, |review, cx| {
                        let (Some(repo), Some(file)) =
                            (&review.worktree.repo, &review.diff.current)
                        else {
                            return;
                        };
                        if !Arc::ptr_eq(&file.snapshot, &snapshot)
                            || !scope.matches(
                                &repo.directory,
                                repo.distro.as_deref(),
                                review.languages.catalog.generation,
                            )
                        {
                            return;
                        }
                        if review.navigation_approval().is_none() {
                            review.navigation.approval =
                                Some(Arc::new(NavigationApproval::new(scope.clone())));
                        }
                        review.go_to_definition(origin.clone(), window, cx);
                    });
                    true
                })
        });
    }
}

fn use_language<T>(
    worker: &LanguageWorker,
    approval: &NavigationApproval,
    repo: &Repository,
    project: Project,
    request: impl FnOnce(&mut Session) -> Result<T>,
) -> Result<T> {
    let mut slot = worker.lock().map_err(|_| "The language session stopped.")?;
    approval.check()?;
    slot.retain(|(used, _)| used.elapsed() < LANGUAGE_IDLE);
    let active = slot
        .iter()
        .position(|(_, session)| session.key() == project.key());
    let mut session = if let Some((_, session)) = active.and_then(|index| slot.remove(index)) {
        session
    } else {
        // TypeScript and Angular commonly alternate in one diff.
        if slot.len() == 2 {
            slot.pop_front();
        }
        Session::start_with_spawn(repo, &project, |command| {
            approval.launch(|| command.spawn())
        })?
    };
    approval.check()?;
    let result = request(&mut session);
    if approval.check().is_ok()
        && result
            .as_ref()
            .map_or_else(|error| error == OUTDATED, |_| true)
    {
        slot.push_back((Instant::now(), session));
    }
    result
}

fn definition_target(
    repo: &Repository,
    changes: &[Change],
    definition: Definition,
    snapshots: &[(usize, Arc<DiffSnapshot>)],
    languages: &Catalog,
) -> Result<DefinitionTarget> {
    let position = DiffLinePosition::new(&definition.path, DiffSide::Modified, definition.line);
    let path = Path::new(&definition.path);
    if let Some((index, change)) = changes
        .iter()
        .enumerate()
        .find(|(_, change)| change.path == definition.path)
    {
        let revision = repo.source_revision(path)?.ok_or(OUTDATED)?;
        let snapshot =
            if let Some((_, snapshot)) = snapshots.iter().find(|(cached, _)| *cached == index) {
                snapshot.clone()
            } else {
                Arc::new(load_diff(repo, change, languages)?)
            };
        if snapshot.revision.as_ref() != Some(&revision) {
            return Err(OUTDATED.into());
        }
        if !snapshot.files.is_empty() {
            return Ok(DefinitionTarget {
                snapshot,
                position,
                change_index: Some(index),
            });
        }
    }
    let text = repo.read_source(path)?;
    if text.lines().nth(definition.line - 1).is_none() {
        return Err(OUTDATED.into());
    }
    let file = highlight(DiffFile::unchanged(definition.path, &text), repo, languages);
    Ok(DefinitionTarget {
        snapshot: Arc::new(DiffSnapshot {
            files: vec![file],
            hunks: Arc::default(),
            revision: None,
            cost: 0,
        }),
        position,
        change_index: None,
    })
}

#[cfg(test)]
mod navigation_tests {
    use super::{
        Catalog, Definition, NavigationApproval, NavigationScope, OUTDATED, Repository,
        definition_target, load_diff,
    };
    use std::{cell::Cell, fs, io, path::PathBuf, process::Command, sync::Arc};

    fn scope() -> NavigationScope {
        NavigationScope {
            directory: PathBuf::from("/workspace"),
            distro: Some("Ubuntu".into()),
            generation: 1,
        }
    }

    #[test]
    fn revision_of_the_same_worktree_keeps_approval_scope() {
        let scope = scope();
        assert!(scope.matches(&scope.directory, Some("Ubuntu"), 1));
        assert!(!scope.matches(&scope.directory, Some("Debian"), 1));
        assert!(!scope.matches(&scope.directory, None, 1));
        assert!(!scope.matches(&scope.directory.join("other"), Some("Ubuntu"), 1));
        assert!(!scope.matches(&scope.directory, Some("Ubuntu"), 2));
    }

    #[test]
    fn queued_worker_cannot_launch_after_approval_is_revoked() {
        let approval = Arc::new(NavigationApproval::new(scope()));
        let pending = Arc::clone(&approval);
        let launches = Cell::new(0);
        let launch = || {
            launches.set(launches.get() + 1);
            Ok(())
        };
        assert!(approval.launch(launch).is_ok());
        approval.revoke();
        let error = pending.launch(launch).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(launches.get(), 1);
    }

    #[test]
    fn definition_routes_to_the_current_diff_and_rejects_an_edited_cached_target() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        git(&["init", "-qb", "main"]);
        let target_path = root.join("target.ts");
        fs::write(&target_path, "export const answer = 1;\n").unwrap();
        git(&["add", "target.ts"]);
        git(&[
            "-c",
            "user.name=Unstaged Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "base",
        ]);
        fs::write(&target_path, "export const answer = 2;\n").unwrap();

        let (repo, changes) = Repository::open(root.to_owned(), None).unwrap();
        let catalog = Catalog::default();
        let snapshot = Arc::new(load_diff(&repo, &changes[0], &catalog).unwrap());
        let destination = || Definition {
            path: "target.ts".into(),
            line: 1,
        };
        let cached = [(0, snapshot.clone())];
        let target = definition_target(&repo, &changes, destination(), &cached, &catalog).unwrap();
        assert_eq!(target.change_index, Some(0));
        assert!(Arc::ptr_eq(&target.snapshot, &snapshot));

        fs::write(&target_path, "export const answer = 30;\n").unwrap();
        assert_eq!(
            definition_target(&repo, &changes, destination(), &cached, &catalog)
                .err()
                .as_deref(),
            Some(OUTDATED)
        );
    }
}
