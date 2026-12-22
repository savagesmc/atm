use std::time::Instant;

use chrono::Utc;
use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

use atm::git_diff::{
    compute_inline_diff_ranges, parse_git_diff_output, DiffFile, DiffHunk, DiffLayout, DiffLine,
    DiffLineKind, DiffScope, FileStatus, GitDiffReport,
};
use atm::model::{
    AgentKind, AgentState, DetectionSource, HostHealth, PaneKey, RawPane, TrackedPane,
};
use atm::supervisor::{DashboardSnapshot, HostInfo};
use atm::ui::app::{AppState, FocusedPane, InputMode, SelectionMode};
use atm::ui::keymap::{map_key_event_for_context, UiCommand};
use atm::ui::mouse::map_mouse_event;
use atm::ui::render;
use atm::ui::theme::ThemeName;

fn buffer_to_string(buf: &ratatui::buffer::Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn make_pane_snapshot(cwd: &str) -> DashboardSnapshot {
    let now = Utc::now();
    DashboardSnapshot {
        hosts: vec![HostInfo {
            name: "local".to_string(),
            ssh_target: None,
            is_local: true,
            auto_detected: false,
            health: HostHealth::Connected,
            tmux_version: None,
            agent_count: 1,
            last_ok: Some(now),
        }],
        panes: vec![TrackedPane {
            key: PaneKey::new("local", "%1"),
            raw: RawPane {
                pane_id: "%1".to_string(),
                session_name: "work".to_string(),
                window_index: 0,
                pane_index: 0,
                window_name: "code".to_string(),
                pane_current_command: "claude".to_string(),
                pane_title: "Refactor parser".to_string(),
                pane_current_path: cwd.to_string(),
                pane_pid: 1234,
                captured_ansi: Some("live terminal output".to_string()),
                ..RawPane::default()
            },
            agent: AgentKind::Claude,
            state: AgentState::Idle,
            source: DetectionSource::Heuristic,
            reason: "test fixture".to_string(),
            state_since: now,
            last_seen: now,
            unacked_done: false,
            tokens: None,
        }],
        unmanaged_agents: Vec::new(),
        worktree_conflicts: Vec::new(),
        pr_statuses: Vec::new(),
        updated_at: now,
    }
}

#[cfg(unix)]
fn run_git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn parse_git_diff_output_handles_motd_unified_diff_renames_binary_and_untracked() {
    let sentinel = "ATM_DIFF_TEST_01";
    let raw = [
        "Welcome to remote host MOTD",
        &format!("{sentinel}:BEGIN"),
        "IS_GIT=1",
        "ROOT=/workspace/demo",
        "BRANCH=feat/diff",
        "HAS_HEAD=1",
        "BASE_REF=origin/main",
        "MERGE_BASE=abc123",
        &format!("{sentinel}:STATUS"),
        " M src/main.rs",
        "R  src/old.rs -> src/new.rs",
        "?? notes.txt",
        &format!("{sentinel}:DIFF"),
        "diff --git a/src/main.rs b/src/main.rs",
        "index 1111111..2222222 100644",
        "--- a/src/main.rs",
        "+++ b/src/main.rs",
        "@@ -10,3 +10,4 @@ fn main() {",
        "     let x = 1;",
        "-    let msg = \"hello\";",
        "+    let msg = \"hello world\";",
        "+    println!(\"{msg}\");",
        " }",
        "diff --git a/assets/logo.png b/assets/logo.png",
        "Binary files a/assets/logo.png and b/assets/logo.png differ",
        "diff --git a/src/old.rs b/src/new.rs",
        "similarity index 95%",
        "rename from src/old.rs",
        "rename to src/new.rs",
        "@@ -1,1 +1,1 @@",
        "-pub const OLD: u32 = 1;",
        "+pub const NEW: u32 = 2;",
        &format!("{sentinel}:UNTRACKED"),
        &format!("{sentinel}:UNTRACKED_FILE\tnotes.txt"),
        "first untracked line",
        "second untracked line",
        "",
        &format!("{sentinel}:UNTRACKED_EOF"),
        &format!("{sentinel}:END"),
    ]
    .join("\n");

    let report =
        parse_git_diff_output(&raw, sentinel, DiffScope::WorkingTree).expect("parse diff report");
    assert!(report.is_git_repo);
    assert_eq!(report.branch.as_deref(), Some("feat/diff"));
    assert_eq!(report.base_ref.as_deref(), Some("origin/main"));
    assert_eq!(report.files.len(), 4);

    assert_eq!(report.files[0].path, "src/main.rs");
    assert_eq!(report.files[0].status, FileStatus::Modified);
    assert_eq!(report.files[0].additions, 2);
    assert_eq!(report.files[0].deletions, 1);
    assert_eq!(report.files[0].hunks[0].lines[0].old_line, Some(10));
    assert_eq!(report.files[0].hunks[0].lines[0].new_line, Some(10));
    assert_eq!(
        report.files[0].hunks[0].lines[1].kind,
        DiffLineKind::Deletion
    );
    assert_eq!(
        report.files[0].hunks[0].lines[2].kind,
        DiffLineKind::Addition
    );

    assert_eq!(report.files[1].path, "assets/logo.png");
    assert!(report.files[1].is_binary);

    assert_eq!(report.files[2].path, "src/new.rs");
    assert_eq!(report.files[2].old_path.as_deref(), Some("src/old.rs"));
    assert_eq!(report.files[2].status, FileStatus::Renamed);

    assert_eq!(report.files[3].path, "notes.txt");
    assert_eq!(report.files[3].status, FileStatus::Untracked);
    assert_eq!(report.files[3].additions, 2);
    assert_eq!(report.total_additions, 5);
    assert_eq!(report.total_deletions, 2);
}

#[test]
fn compute_inline_diff_ranges_pinpoints_changed_tokens() {
    let old = "let timeout_ms = 500;";
    let new = "let timeout_ms = 1250;";
    let (old_ranges, new_ranges) = compute_inline_diff_ranges(old, new);
    assert_eq!(old_ranges.len(), 1);
    assert_eq!(new_ranges.len(), 1);
    assert_eq!(&old[old_ranges[0].0..old_ranges[0].1], "500");
    assert_eq!(&new[new_ranges[0].0..new_ranges[0].1], "1250");
}

#[cfg(unix)]
#[tokio::test]
async fn fetch_git_diff_end_to_end_local_repo_working_branch_and_non_git() {
    use std::process::Command;

    use atm::git_diff::build_git_diff_script;
    use atm::transport::probe_script::generate_sentinel;
    use tempfile::tempdir;

    let run_diff_script = |cwd: &str, scope: DiffScope| -> GitDiffReport {
        let sentinel = generate_sentinel();
        let script = build_git_diff_script(cwd, scope, &sentinel);
        let out = Command::new("sh")
            .arg("-c")
            .arg(&script)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("run diff script");
        assert!(out.status.success(), "diff script failed");
        let stdout = String::from_utf8_lossy(&out.stdout);
        parse_git_diff_output(&stdout, &sentinel, scope).expect("parse script stdout")
    };

    // 1. Non-git directory returns is_git_repo == false cleanly.
    let non_git = tempdir().expect("temp non-git dir");
    let non_git_report = run_diff_script(
        non_git.path().to_str().expect("utf8 path"),
        DiffScope::WorkingTree,
    );
    assert!(!non_git_report.is_git_repo);
    assert!(non_git_report.files.is_empty());

    // 2. Real git repo with base branch, feature branch commit, working edits, and untracked file.
    let repo = tempdir().expect("temp git repo");
    run_git(repo.path(), &["init", "-b", "main"]);
    std::fs::write(repo.path().join("lib.rs"), "pub fn val() -> u32 { 1 }\n").unwrap();
    run_git(repo.path(), &["add", "lib.rs"]);
    run_git(repo.path(), &["commit", "-m", "initial"]);

    run_git(repo.path(), &["checkout", "-b", "feat/demo"]);
    std::fs::write(
        repo.path().join("branch_file.rs"),
        "pub const B: u32 = 2;\n",
    )
    .unwrap();
    run_git(repo.path(), &["add", "branch_file.rs"]);
    run_git(repo.path(), &["commit", "-m", "branch commit"]);

    std::fs::write(repo.path().join("lib.rs"), "pub fn val() -> u32 { 42 }\n").unwrap();
    std::fs::write(repo.path().join("untracked.md"), "hello\nworld\n").unwrap();

    let cwd = repo.path().to_str().expect("utf8 path");
    let working = run_diff_script(cwd, DiffScope::WorkingTree);
    assert!(working.is_git_repo);
    assert_eq!(working.branch.as_deref(), Some("feat/demo"));
    assert!(working
        .files
        .iter()
        .any(|f| f.path == "lib.rs" && f.additions == 1 && f.deletions == 1));
    assert!(working.files.iter().any(|f| f.path == "untracked.md"
        && f.status == FileStatus::Untracked
        && f.additions == 2));
    assert!(!working.files.iter().any(|f| f.path == "branch_file.rs"));

    let branch = run_diff_script(cwd, DiffScope::BranchVsBase);
    assert!(branch.is_git_repo);
    assert_eq!(branch.base_ref.as_deref(), Some("main"));
    assert!(branch.files.iter().any(|f| f.path == "branch_file.rs"));
    assert!(branch.files.iter().any(|f| f.path == "lib.rs"));
}

#[test]
fn diff_view_renders_unified_and_side_by_side_with_navigation_summary_and_visual_select() {
    let report = GitDiffReport {
        is_git_repo: true,
        repo_root: Some("/workspace/demo".to_string()),
        branch: Some("feat/git-diff".to_string()),
        base_ref: Some("staging".to_string()),
        scope: DiffScope::WorkingTree,
        files: vec![
            DiffFile {
                path: "src/alpha.rs".to_string(),
                old_path: None,
                status: FileStatus::Modified,
                additions: 1,
                deletions: 1,
                is_binary: false,
                hunks: vec![DiffHunk {
                    header: "@@ -1,3 +1,3 @@ fn alpha()".to_string(),
                    old_start: 1,
                    new_start: 1,
                    lines: vec![
                        DiffLine {
                            kind: DiffLineKind::Context,
                            old_line: Some(1),
                            new_line: Some(1),
                            text: "fn alpha() {".to_string(),
                        },
                        DiffLine {
                            kind: DiffLineKind::Deletion,
                            old_line: Some(2),
                            new_line: None,
                            text: "    let value = 10;".to_string(),
                        },
                        DiffLine {
                            kind: DiffLineKind::Addition,
                            old_line: None,
                            new_line: Some(2),
                            text: "    let value = 99;".to_string(),
                        },
                        DiffLine {
                            kind: DiffLineKind::Context,
                            old_line: Some(3),
                            new_line: Some(3),
                            text: "}".to_string(),
                        },
                    ],
                }],
            },
            DiffFile {
                path: "src/beta.rs".to_string(),
                old_path: None,
                status: FileStatus::Untracked,
                additions: 2,
                deletions: 0,
                is_binary: false,
                hunks: vec![DiffHunk {
                    header: "@@ -0,0 +1,2 @@ (untracked file)".to_string(),
                    old_start: 0,
                    new_start: 1,
                    lines: vec![
                        DiffLine {
                            kind: DiffLineKind::Addition,
                            old_line: None,
                            new_line: Some(1),
                            text: "pub fn beta() -> bool {".to_string(),
                        },
                        DiffLine {
                            kind: DiffLineKind::Addition,
                            old_line: None,
                            new_line: Some(2),
                            text: "    true".to_string(),
                        },
                    ],
                }],
            },
        ],
        total_additions: 3,
        total_deletions: 1,
        truncated: false,
    };

    let mut app = AppState::new();
    app.update_snapshot(make_pane_snapshot("/workspace/demo"));
    assert!(app.toggle_diff_view());
    assert_eq!(app.focus, FocusedPane::Preview);
    app.diff_view.report = Some(report);

    // Keybindings for Diff view.
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            crossterm::event::KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT)
        ),
        UiCommand::ToggleDiffView
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            crossterm::event::KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SHIFT)
        ),
        UiCommand::ToggleDiffLayout
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            crossterm::event::KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE)
        ),
        UiCommand::ToggleDiffScope
    );

    // 1. Unified layout across all themes renders cleanly with changed-files summary.
    let backend = TestBackend::new(140, 28);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    for theme in ThemeName::all() {
        app.theme_name = *theme;
        terminal
            .draw(|frame| render::draw(frame, &mut app, Instant::now()))
            .expect("render unified diff");
        let rendered = buffer_to_string(terminal.backend().buffer());
        assert!(rendered.contains(" DIFF "));
        assert!(rendered.contains("Changed Files"));
        assert!(rendered.contains("src/alpha.rs"));
        assert!(rendered.contains("src/beta.rs"));
        assert!(rendered.contains("let value = 99;"));
    }

    assert_eq!(app.diff_view.file_line_offsets.len(), 2);
    assert_eq!(app.diff_view.hunk_line_offsets.len(), 2);

    // Clicking the second file row in the summary strip jumps scroll to src/beta.rs.
    let summary = app.diff_view.summary_area.expect("summary strip visible");
    let click_second = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: summary.x + 4,
        row: summary.y + 2, // row 0 header, row 1 file 0, row 2 file 1
        modifiers: KeyModifiers::NONE,
    };
    let _ = map_mouse_event(&mut app, click_second);
    assert!(app.preview_scroll.is_some());

    // 2. Side-by-Side layout renders both old and new columns cleanly.
    assert_eq!(app.toggle_diff_layout(), DiffLayout::SideBySide);
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render side-by-side diff");
    let split_rendered = buffer_to_string(terminal.backend().buffer());
    assert!(split_rendered.contains("Split"));
    assert!(split_rendered.contains("let value = 10;"));
    assert!(split_rendered.contains("let value = 99;"));

    // 3. Visual mode works seamlessly inside Diff view.
    assert!(app.enter_visual(SelectionMode::Line));
    assert_eq!(app.mode, InputMode::Visual);
    assert!(app.selected_preview_text().is_some());
    app.exit_visual();

    // 4. Closing diff view returns cleanly to live terminal output.
    assert!(!app.toggle_diff_view());
    assert!(!app.diff_view.open);
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render live terminal after closing diff");
    assert!(buffer_to_string(terminal.backend().buffer()).contains("live terminal output"));
}

#[test]
fn parse_worktree_dirty_scan_and_compute_cross_worktree_conflicts() {
    use std::collections::HashMap;

    use atm::git_diff::{
        compute_worktree_conflicts, parse_worktree_dirty_scan_output, WorktreeDirtyState,
    };

    let sentinel = "__ATM_WT_TEST__";
    let stdout = format!(
        "MOTD noise\n\
         {sentinel}_START\n\
         CWD\t/repo\n\
         COMMON\t/repo/.git\n\
         TOP\t/repo\n\
         FILE\tsrc/auth.rs\n\
         FILE\tsrc/main.rs\n\
         END_CWD\n\
         CWD\t/repo-wt-b\n\
         COMMON\t/repo/.git\n\
         TOP\t/repo-wt-b\n\
         FILE\tsrc/auth.rs\n\
         FILE\tsrc/billing.rs\n\
         END_CWD\n\
         {sentinel}_END\n"
    );

    let states = parse_worktree_dirty_scan_output(&stdout, sentinel).expect("parse dirty scan");
    assert_eq!(states.len(), 2);
    assert_eq!(
        states[0],
        WorktreeDirtyState {
            cwd: "/repo".to_string(),
            common_dir: "/repo/.git".to_string(),
            worktree_root: "/repo".to_string(),
            modified_files: vec!["src/auth.rs".to_string(), "src/main.rs".to_string()],
        }
    );

    let mut p1 = make_pane_snapshot("/repo").panes.pop().unwrap();
    p1.key = PaneKey::new("local", "%1");
    let mut p2 = make_pane_snapshot("/repo-wt-b").panes.pop().unwrap();
    p2.key = PaneKey::new("local", "%2");
    let mut p3_same_wt = make_pane_snapshot("/repo").panes.pop().unwrap();
    p3_same_wt.key = PaneKey::new("local", "%3");

    let mut by_host = HashMap::new();
    by_host.insert("local".to_string(), states.clone());

    // Two panes in DIFFERENT worktrees touching `src/auth.rs` produce a conflict.
    let conflicts = compute_worktree_conflicts(&[p1.clone(), p2], &by_host);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].path, "src/auth.rs");
    assert_eq!(
        conflicts[0].panes,
        vec![PaneKey::new("local", "%1"), PaneKey::new("local", "%2")]
    );

    // Two panes in the SAME worktree root do NOT produce a cross-worktree conflict.
    let same_wt_conflicts = compute_worktree_conflicts(&[p1, p3_same_wt], &by_host);
    assert!(same_wt_conflicts.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn scan_host_worktree_dirty_files_end_to_end_local_sibling_worktrees() {
    use std::collections::HashMap;
    use std::process::Command;

    use atm::git_diff::{compute_worktree_conflicts, scan_host_worktree_dirty_files};
    use atm::transport::local::LocalTransport;
    use tempfile::tempdir;

    let tmp = tempdir().expect("tempdir");
    let main_repo = tmp.path().join("repo");
    let wt_b = tmp.path().join("repo-wt-b");
    std::fs::create_dir_all(&main_repo).expect("mkdir");

    let run_git_cmd = |cwd: &std::path::Path, args: &[&str]| {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("git");
        assert!(out.status.success(), "git {:?} failed", args);
    };

    run_git_cmd(&main_repo, &["init", "-b", "main"]);
    std::fs::create_dir_all(main_repo.join("src")).expect("src dir");
    std::fs::write(main_repo.join("src/lib.rs"), "pub fn v() -> u32 { 1 }\n").expect("write");
    run_git_cmd(&main_repo, &["add", "."]);
    run_git_cmd(&main_repo, &["commit", "-m", "init"]);
    run_git_cmd(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/b",
            wt_b.to_str().expect("wt_b"),
        ],
    );

    // Edit `src/lib.rs` in BOTH worktrees, plus `wt_only.rs` in wt_b only.
    std::fs::write(main_repo.join("src/lib.rs"), "pub fn v() -> u32 { 2 }\n").expect("edit main");
    std::fs::write(wt_b.join("src/lib.rs"), "pub fn v() -> u32 { 3 }\n").expect("edit wt");
    std::fs::write(wt_b.join("wt_only.rs"), "// only in b\n").expect("write wt_only");

    let main_str = main_repo.to_str().expect("main").to_string();
    let wt_str = wt_b.to_str().expect("wt").to_string();

    let transport = LocalTransport::new();
    let states = scan_host_worktree_dirty_files(&transport, &[main_str.clone(), wt_str.clone()])
        .await
        .expect("scan worktrees");
    assert_eq!(states.len(), 2);

    let mut p1 = make_pane_snapshot(&main_str).panes.pop().unwrap();
    p1.key = PaneKey::new("local", "%1");
    let mut p2 = make_pane_snapshot(&wt_str).panes.pop().unwrap();
    p2.key = PaneKey::new("local", "%2");

    let mut by_host = HashMap::new();
    by_host.insert("local".to_string(), states);

    let conflicts = compute_worktree_conflicts(&[p1, p2], &by_host);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].path, "src/lib.rs");
}
