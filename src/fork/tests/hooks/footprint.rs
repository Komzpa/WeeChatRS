use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    process::{Command, Output},
};

const FORK_BASE: &str = "0146580df3e9807c94da8e408a8169c5676eda96";
const FOOTPRINT: &str = include_str!("footprint.tsv");

struct Allowance<'a> {
    deleted: usize,
    unmarked: usize,
    markers: usize,
    digest: &'a str,
}

fn is_marker(line: &str) -> bool {
    line.trim_start().starts_with("// fork-hook: ")
}

fn seam_line(previous: Option<&&str>, line: &str) -> bool {
    let line = line.trim_start();
    is_marker(line)
        || (previous.is_some_and(|previous| is_marker(previous))
            && !line.is_empty()
            && !line.starts_with("//")
            && !line.starts_with("/*"))
}

// Pin the non-seam text (including the remaining exceptions) for source
// archives. Counts alone would allow an unmarked replacement of equal size.
fn non_seam_digest(bytes: &[u8]) -> String {
    let Ok(source) = std::str::from_utf8(bytes) else {
        return format!("{:x}", Sha256::digest(bytes));
    };
    let mut digest = Sha256::new();
    let mut previous = None;
    for line in source.lines() {
        if !seam_line(previous.as_ref(), line) {
            digest.update(line.as_bytes());
            digest.update(b"\n");
        }
        previous = Some(line);
    }
    format!("{:x}", digest.finalize())
}

fn git(root: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new("git").current_dir(root).args(args).output()
}

fn git_stdout(root: &Path, args: &[&str]) -> String {
    let output = git(root, args).expect("git was available at the start of the footprint check");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("upstream paths and source diffs are UTF-8")
}

fn check_diff(root: &Path, path: &str, allowance: &Allowance) {
    let lines = fs::read_to_string(root.join(path)).expect("modified upstream file is readable");
    let lines: Vec<_> = lines.lines().collect();
    let diff = git_stdout(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            "--no-indent-heuristic",
            "--unified=0",
            FORK_BASE,
            "--",
            path,
        ],
    );
    let (mut deleted, mut unmarked, mut next_line) = (0, Vec::new(), None);
    let mut additions = BTreeSet::new();
    for line in diff.lines() {
        if line.starts_with("@@ ") {
            let new_range = line.split_whitespace().nth(2).unwrap();
            let start = new_range[1..].split(',').next().unwrap();
            next_line = Some(start.parse::<usize>().unwrap().saturating_sub(1));
        } else if let Some(index) = next_line.as_mut() {
            match line.as_bytes().first() {
                Some(b'-') => deleted += 1,
                Some(b'+') => {
                    additions.insert(*index);
                    if !seam_line(
                        index.checked_sub(1).and_then(|i| lines.get(i)),
                        lines[*index],
                    ) {
                        unmarked.push(*index + 1);
                    }
                    *index += 1;
                }
                Some(b' ') => *index += 1,
                _ => {}
            }
        }
    }
    for (index, line) in lines.iter().enumerate().filter(|(_, line)| is_marker(line)) {
        assert!(additions.contains(&(index + 1)), "{path}:{} marks an unchanged upstream line: {}", index + 1, line.trim());
    }
    assert!(
        deleted <= allowance.deleted && unmarked.len() <= allowance.unmarked,
        "{path}: deleted {deleted} upstream lines (limit {}), unmarked additions at {unmarked:?} (limit {})",
        allowance.deleted, allowance.unmarked,
    );
}

#[test]
fn upstream_fork_footprint_stays_within_the_allow_list() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let allowances: BTreeMap<_, _> = FOOTPRINT
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|entry| {
            let [path, deleted, unmarked, markers, digest, reason]: [&str; 6] =
                entry.split('\t').collect::<Vec<_>>().try_into().unwrap();
            if deleted != "0" || unmarked != "0" {
                assert!(
                    !reason.is_empty() && reason != "-" && !reason.starts_with("Review and record"),
                    "{path}: record why this upstream edit is needed in footprint.tsv"
                );
            }
            (
                path,
                Allowance {
                    deleted: deleted.parse().unwrap(),
                    unmarked: unmarked.parse().unwrap(),
                    markers: markers.parse().unwrap(),
                    digest,
                },
            )
        })
        .collect();

    // A source archive may have no git binary or live inside another repository.
    let has_git = match git(root, &["--version"]) {
        Ok(output) => output.status.success(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => panic!("could not run git: {error}"),
    };
    if root.join(".git").exists() && has_git {
        let paths = git_stdout(root, &["ls-tree", "-rz", "--name-only", FORK_BASE]);
        assert!(
            paths.split_terminator('\0').eq(allowances.keys().copied()),
            "the footprint table must cover every file at {FORK_BASE}"
        );
        let docs = fs::read_to_string(root.join("docs/fork.md")).unwrap();
        let allowed_additions: BTreeSet<_> = docs.split("### Added files outside src/fork/\n")
            .nth(1).unwrap().lines().skip_while(|line| line.is_empty())
            .map_while(|line| line.strip_prefix("- `").and_then(|path| path.strip_suffix('`')))
            .collect();
        let added = git_stdout(root, &["diff", "--name-only", "--no-renames", "--diff-filter=A", "-z", FORK_BASE]);
        let added: BTreeSet<_> = added.split_terminator('\0').filter(|path| !path.starts_with("src/fork/")).collect();
        assert_eq!(added, allowed_additions, "added files outside src/fork/");
        let summary = git_stdout(root, &["diff", "--summary", "--no-renames", FORK_BASE]);
        assert!(!summary.lines().any(|line| line.trim_start().starts_with("mode change ")),
            "upstream file modes changed: {summary}");
        let changed = git_stdout(
            root,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "--diff-filter=DMT",
                "-z",
                FORK_BASE,
            ],
        );
        for path in changed.split_terminator('\0') {
            check_diff(root, path, &allowances[path]);
        }
    }
    for (path, allowance) in allowances {
        let bytes = fs::read(root.join(path))
            .unwrap_or_else(|error| panic!("cannot read upstream file {path}: {error}"));
        let markers = std::str::from_utf8(&bytes).map_or(0, |source| source.lines().filter(|line| is_marker(line)).count());
        assert!(markers <= allowance.markers, "{path}: {markers} markers exceeds ceiling {}", allowance.markers);
        assert_eq!(
            non_seam_digest(&bytes),
            allowance.digest,
            "{path}: non-seam content changed; restore upstream lines or document and update the allowance",
        );
    }
}
