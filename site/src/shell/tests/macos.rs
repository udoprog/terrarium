use crate::shell::{ChangeKind, Os, Shell, Stream};

fn shell() -> Shell {
    let mut shell = Shell::new();
    shell.switch(Os::Macos);
    shell
}

/// Run `line`, and what it printed to standard output, failing on errors.
fn ok(shell: &mut Shell, line: &str) -> String {
    let output = shell.run(line);
    assert_eq!(output.stream(Stream::Stderr), "", "{line}");
    assert_eq!(output.status, 0, "{line}");
    output.stream(Stream::Stdout)
}

/// Run `line`, and what it printed to standard error, failing unless it
/// failed.
fn fails(shell: &mut Shell, line: &str) -> String {
    let output = shell.run(line);
    assert_ne!(output.status, 0, "{line}");
    output.stream(Stream::Stderr)
}

/// What is staged, one line per path.
fn status(shell: &mut Shell) -> String {
    ok(shell, "status")
}

#[test]
fn prompt() {
    let mut shell = shell();
    assert_eq!(shell.prompt(), "guest@terrarium ~ % ");
    assert_eq!(ok(&mut shell, "pwd"), "/Users/guest\n");
    assert_eq!(
        ok(&mut shell, "echo $HOME $SHELL"),
        "/Users/guest /bin/zsh\n"
    );

    ok(&mut shell, "cd project/src");
    assert_eq!(shell.prompt(), "guest@terrarium src % ");
    ok(&mut shell, "cd /");
    assert_eq!(shell.prompt(), "guest@terrarium / % ");
    ok(&mut shell, "cd");
    assert_eq!(shell.prompt(), "guest@terrarium ~ % ");
}

#[test]
fn readme() {
    let mut shell = shell();
    let readme = ok(&mut shell, "cat README");
    assert!(
        readme.starts_with("Welcome to terrarium's macOS shell!\n"),
        "{readme}"
    );
    assert_eq!(ok(&mut shell, "cat readme"), readme);
    assert_eq!(ok(&mut shell, "cat ReadMe"), readme);
}

#[test]
fn case_insensitive() {
    let mut shell = shell();
    assert_eq!(
        ok(&mut shell, "head -n 1 NOTES.TXT"),
        "- water the plants\n"
    );

    // Writing to another case of a name writes to what is there, which keeps
    // its name.
    ok(&mut shell, "echo hi > Notes.txt");
    assert_eq!(ok(&mut shell, "cat NOTES.TXT"), "hi\n");
    assert_eq!(
        ok(&mut shell, "ls"),
        "Desktop  Documents  README  notes.txt  project\n"
    );
    assert_eq!(status(&mut shell), "M  /Users/guest/notes.txt\n");

    let changes = shell.changes().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].path, "/Users/guest/notes.txt");
    assert_eq!(changes[0].kind, ChangeKind::Modified);

    assert_eq!(
        fails(&mut shell, "mkdir NOTES.txt"),
        "mkdir: cannot create directory 'NOTES.txt': File exists\n"
    );
}

#[test]
fn rename_case() {
    let mut shell = shell();
    ok(&mut shell, "mv notes.txt Notes.txt");
    assert_eq!(
        ok(&mut shell, "ls"),
        "Desktop  Documents  Notes.txt  README  project\n"
    );
    assert_eq!(
        status(&mut shell),
        "R  /Users/guest/notes.txt -> /Users/guest/Notes.txt\n"
    );

    // Moving over something by another case of its name keeps the name that
    // is there.
    ok(&mut shell, "echo new > draft && mv draft NOTES.TXT");
    assert_eq!(
        ok(&mut shell, "ls"),
        "Desktop  Documents  Notes.txt  README  project\n"
    );
    assert_eq!(ok(&mut shell, "cat notes.txt"), "new\n");
}

#[test]
fn full_folding() {
    let mut shell = shell();
    ok(&mut shell, "touch straße; ls STRASSE");
    assert_eq!(ok(&mut shell, "ls STRASSE"), "STRASSE\n");
    assert_eq!(ok(&mut shell, "echo big > STRAẞE && cat strasse"), "big\n");
    assert_eq!(ok(&mut shell, "ls Straße"), "Straße\n");
    assert_eq!(ok(&mut shell, "find . -name 'stra*'"), "./straße\n");
}

#[test]
fn cd_any_case() {
    let mut shell = shell();
    ok(&mut shell, "cd PROJECT/SRC");
    assert_eq!(ok(&mut shell, "pwd"), "/Users/guest/PROJECT/SRC\n");
    assert_eq!(ok(&mut shell, "ls"), "main.rs\n");
}

#[test]
fn private() {
    let mut shell = shell();
    let long = ok(&mut shell, "ls -l /");
    assert!(long.contains(" etc -> private/etc\n"), "{long}");
    assert!(long.contains(" tmp -> private/tmp\n"), "{long}");
    assert!(long.contains("root  wheel "), "{long}");
    assert!(ok(&mut shell, "cat /etc/hosts").starts_with("127.0.0.1"));

    let home = ok(&mut shell, "ls -l");
    assert!(home.contains("guest staff "), "{home}");
}

#[test]
fn zsh_errors() {
    let mut shell = shell();
    assert_eq!(fails(&mut shell, "nope"), "zsh: command not found: nope\n");
    assert_eq!(
        fails(&mut shell, "cd nowhere"),
        "cd: no such file or directory: nowhere\n"
    );
    assert_eq!(
        fails(&mut shell, "cd NOTES.txt"),
        "cd: not a directory: NOTES.txt\n"
    );
    assert_eq!(fails(&mut shell, "cd a b"), "cd: too many arguments\n");
    assert_eq!(
        fails(&mut shell, "echo hi > nowhere/file"),
        "zsh: no such file or directory: nowhere/file\n"
    );
    assert_eq!(
        fails(&mut shell, "export 1x=2"),
        "export: not an identifier: 1x\n"
    );
}

#[test]
fn apply() {
    let mut shell = shell();
    ok(&mut shell, "echo hi > Notes.txt");
    assert_eq!(ok(&mut shell, "apply"), "applied 2 operations\n");
    assert_eq!(status(&mut shell), "nothing staged\n");
    assert_eq!(
        ok(&mut shell, "ls"),
        "Desktop  Documents  README  notes.txt  project\n"
    );

    ok(&mut shell, "mv notes.txt Notes.txt");
    assert_eq!(ok(&mut shell, "apply"), "applied 1 operation\n");
    assert_eq!(ok(&mut shell, "cat NOTES.txt"), "hi\n");
    assert_eq!(
        ok(&mut shell, "ls"),
        "Desktop  Documents  Notes.txt  README  project\n"
    );
}

#[test]
fn exports() {
    let mut shell = shell();
    let env = ok(&mut shell, "export");
    assert!(env.starts_with("HOME=/Users/guest\n"), "{env}");
    assert!(env.contains("\nUSER=guest\n"), "{env}");
}
