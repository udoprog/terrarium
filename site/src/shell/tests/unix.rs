use std::time::{Duration, UNIX_EPOCH};

use terrarium::Clock;

use crate::shell::{Body, ChangeKind, Shell, Stream};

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

#[test]
fn navigation() {
    let mut shell = Shell::new();
    assert_eq!(shell.prompt(), "guest@terrarium:~$ ");
    assert_eq!(ok(&mut shell, "pwd"), "/home/guest\n");

    ok(&mut shell, "cd project/src");
    assert_eq!(shell.prompt(), "guest@terrarium:~/project/src$ ");
    ok(&mut shell, "cd ../..");
    assert_eq!(ok(&mut shell, "pwd"), "/home/guest\n");

    ok(&mut shell, "cd /bin");
    assert_eq!(ok(&mut shell, "pwd"), "/bin\n");
    assert_eq!(ok(&mut shell, "cd -"), "/home/guest\n");
    ok(&mut shell, "cd /");
    ok(&mut shell, "cd");
    assert_eq!(ok(&mut shell, "echo $PWD $OLDPWD"), "/home/guest /\n");

    assert_eq!(
        fails(&mut shell, "cd nowhere"),
        "bash: cd: nowhere: No such file or directory\n"
    );
    assert_eq!(
        fails(&mut shell, "cd notes.txt"),
        "bash: cd: notes.txt: Not a directory\n"
    );
}

#[test]
fn listing() {
    let mut shell = Shell::new();
    assert_eq!(
        ok(&mut shell, "ls"),
        "README  notes.txt  project  project.md\n"
    );
    assert_eq!(
        ok(&mut shell, "ls -A1"),
        ".bashrc\n.config\n.profile\nREADME\nnotes.txt\nproject\nproject.md\n"
    );
    assert!(ok(&mut shell, "ls -a").starts_with(".  ..  .bashrc"));
    assert_eq!(
        ok(&mut shell, "ls -F project"),
        "Cargo.toml  README.md  run.sh  src/\n"
    );
    assert_eq!(ok(&mut shell, "ls -d project"), "project\n");
    assert_eq!(ok(&mut shell, "ls /etc/hostname"), "/etc/hostname\n");

    let long = ok(&mut shell, "ls -l /");
    assert!(long.contains("lrwxrwxrwx root  root  "), "{long}");
    assert!(long.contains(" bin -> usr/bin\n"), "{long}");
    assert!(long.contains("drwxrwxrwt root  root  "), "{long}");

    let long = ok(&mut shell, "ls -l /usr/bin/sudo project/run.sh");
    assert!(long.contains("-rwsr-xr-x root "), "{long}");
    assert!(long.contains("-rw-r--r-- guest guest "), "{long}");

    let output = shell.run("ls nope project/src");
    assert_eq!(
        output.stream(Stream::Stderr),
        "ls: cannot access 'nope': No such file or directory\n"
    );
    assert_eq!(output.stream(Stream::Stdout), "project/src:\nmain.rs\n");
    assert_eq!(output.status, 2);
    assert_eq!(fails(&mut shell, "ls -z"), "ls: invalid option -- 'z'\n");
}

#[test]
fn columns() {
    let mut shell = Shell::new();
    shell.set_width(21);
    assert_eq!(
        ok(&mut shell, "ls"),
        "README     project\nnotes.txt  project.md\n"
    );
}

#[test]
fn files() {
    let mut shell = Shell::new();
    ok(&mut shell, "echo hello > a.txt");
    ok(&mut shell, "echo 'there  you' >> a.txt");
    assert_eq!(ok(&mut shell, "cat a.txt"), "hello\nthere  you\n");
    ok(&mut shell, "echo -n replaced > a.txt");
    assert_eq!(
        ok(&mut shell, "cat a.txt /etc/hostname"),
        "replacedterrarium\n"
    );

    assert_eq!(
        fails(&mut shell, "cat nope"),
        "cat: nope: No such file or directory\n"
    );
    assert_eq!(
        fails(&mut shell, "cat project"),
        "cat: project: Is a directory\n"
    );
    assert_eq!(
        fails(&mut shell, "echo x > nowhere/file"),
        "bash: nowhere/file: No such file or directory\n"
    );

    ok(&mut shell, "touch empty notes.txt");
    assert_eq!(ok(&mut shell, "cat empty"), "");
    assert!(ok(&mut shell, "cat notes.txt").starts_with("- water"));

    let output = shell.run("cat a.txt nope a.txt");
    assert_eq!(
        output.text(),
        "replacedcat: nope: No such file or directory\nreplaced"
    );
}

#[test]
fn directories() {
    let mut shell = Shell::new();
    ok(&mut shell, "mkdir one");
    ok(&mut shell, "mkdir -p two/three/four");
    assert_eq!(
        fails(&mut shell, "mkdir one"),
        "mkdir: cannot create directory 'one': File exists\n"
    );
    assert_eq!(
        fails(&mut shell, "mkdir x/y"),
        "mkdir: cannot create directory 'x/y': No such file or directory\n"
    );
    assert_eq!(
        fails(&mut shell, "rmdir two"),
        "rmdir: failed to remove 'two': Directory not empty\n"
    );
    ok(&mut shell, "rmdir one");
    assert_eq!(
        fails(&mut shell, "rm two"),
        "rm: cannot remove 'two': Is a directory\n"
    );
    ok(&mut shell, "rm -r two");
    assert_eq!(
        fails(&mut shell, "rm two"),
        "rm: cannot remove 'two': No such file or directory\n"
    );
    ok(&mut shell, "rm -f two");
    ok(&mut shell, "rm notes.txt project.md");
    assert_eq!(ok(&mut shell, "ls"), "README  project\n");
    assert_eq!(
        fails(&mut shell, "rm -r .."),
        "rm: refusing to remove '.' or '..' directory: skipping '..'\n"
    );
}

#[test]
fn moving_and_copying() {
    let mut shell = Shell::new();
    ok(&mut shell, "mv notes.txt todo.txt");
    ok(&mut shell, "mv todo.txt README project");
    assert_eq!(
        ok(&mut shell, "ls project"),
        "Cargo.toml  README  README.md  run.sh  src  todo.txt\n"
    );
    assert_eq!(
        fails(&mut shell, "mv nope x"),
        "mv: cannot stat 'nope': No such file or directory\n"
    );
    assert_eq!(
        fails(
            &mut shell,
            "mv project/todo.txt project/README /etc/hostname"
        ),
        "mv: target '/etc/hostname' is not a directory\n"
    );

    ok(&mut shell, "cp project/todo.txt copy.txt");
    assert!(ok(&mut shell, "cat copy.txt").starts_with("- water"));
    assert_eq!(
        fails(&mut shell, "cp project backup"),
        "cp: -r not specified; omitting directory 'project'\n"
    );
    ok(&mut shell, "cp -r project backup");
    assert_eq!(
        ok(&mut shell, "cat backup/src/main.rs"),
        ok(&mut shell, "cat project/src/main.rs")
    );
    assert_eq!(
        fails(&mut shell, "cp -r project project/inside"),
        "cp: cannot copy a directory, 'project', into itself, 'project/inside'\n"
    );
}

#[test]
fn links() {
    let mut shell = Shell::new();
    assert_eq!(ok(&mut shell, "readlink project.md"), "project/README.md\n");
    assert_eq!(ok(&mut shell, "readlink -f /bin/ls"), "/usr/bin/ls\n");
    assert_eq!(shell.run("readlink notes.txt").status, 1);

    ok(&mut shell, "ln -s notes.txt n");
    assert_eq!(ok(&mut shell, "cat n"), ok(&mut shell, "cat notes.txt"));
    assert_eq!(
        fails(&mut shell, "ln -s x n"),
        "ln: failed to create symbolic link 'n': File exists\n"
    );
    ok(&mut shell, "ln notes.txt hard");
    ok(&mut shell, "ln -s /etc/hostname project");
    assert_eq!(ok(&mut shell, "cat project/hostname"), "terrarium\n");
}

#[test]
fn metadata() {
    let mut shell = Shell::new();
    let stat = ok(&mut shell, "stat /usr/bin/ping");
    assert!(
        stat.starts_with("  File: /usr/bin/ping\n  Size: 20"),
        "{stat}"
    );
    assert!(
        stat.contains("regular file\nAccess: (0755/-rwxr-xr-x)\n"),
        "{stat}"
    );
    assert!(stat.ends_with("  Caps: cap_net_raw=ep\n"), "{stat}");
    assert!(ok(&mut shell, "stat /bin").starts_with("  File: '/bin' -> 'usr/bin'\n"));
    assert_eq!(
        fails(&mut shell, "stat nope"),
        "stat: cannot statx 'nope': No such file or directory\n"
    );

    ok(&mut shell, "chmod +x project/run.sh");
    assert!(ok(&mut shell, "stat project/run.sh").contains("(0755/-rwxr-xr-x)"));
    ok(&mut shell, "chmod 600 project/run.sh");
    assert!(ok(&mut shell, "stat project/run.sh").contains("(0600/-rw-------)"));
    assert_eq!(
        fails(&mut shell, "chmod zz notes.txt"),
        "chmod: invalid mode: 'zz'\n"
    );
    assert_eq!(
        fails(&mut shell, "chmod 644 nope"),
        "chmod: cannot access 'nope': No such file or directory\n"
    );
}

#[test]
fn text() {
    let mut shell = Shell::new();
    ok(
        &mut shell,
        "echo 1 > n; echo 2 >> n; echo 3 >> n; echo 4 >> n",
    );
    assert_eq!(ok(&mut shell, "head -n 2 n"), "1\n2\n");
    assert_eq!(ok(&mut shell, "head -1 n"), "1\n");
    assert_eq!(ok(&mut shell, "tail -n2 n"), "3\n4\n");
    assert_eq!(ok(&mut shell, "tail n"), "1\n2\n3\n4\n");
    assert_eq!(
        ok(&mut shell, "head -n 1 n /etc/hostname"),
        "==> n <==\n1\n\n==> /etc/hostname <==\nterrarium\n"
    );
    assert_eq!(
        fails(&mut shell, "head -n x n"),
        "head: invalid number of lines: 'x'\n"
    );

    assert_eq!(ok(&mut shell, "wc n"), "4 4 8 n\n");
    assert_eq!(
        ok(&mut shell, "wc -l n /etc/hostname"),
        " 4 n\n 1 /etc/hostname\n 5 total\n"
    );
    assert_eq!(
        fails(&mut shell, "wc nope"),
        "wc: nope: No such file or directory\n"
    );
}

#[test]
fn trees() {
    let mut shell = Shell::new();
    assert_eq!(
        ok(&mut shell, "tree project"),
        "project\n\
         ├── Cargo.toml\n\
         ├── README.md\n\
         ├── run.sh\n\
         └── src\n    \
             └── main.rs\n\
         \n\
         1 directory, 4 files\n"
    );
    assert_eq!(
        ok(&mut shell, "tree /var"),
        "/var\n└── log\n    ├── auth.log\n    └── syslog.log\n\n1 directory, 2 files\n"
    );
}

#[test]
fn finding() {
    let mut shell = Shell::new();
    assert_eq!(
        ok(&mut shell, "find project -name '*.md'"),
        "project/README.md\n"
    );
    assert_eq!(
        ok(&mut shell, "find /var -type f"),
        "/var/log/auth.log\n/var/log/syslog.log\n"
    );
    assert_eq!(
        ok(&mut shell, "find project/src"),
        "project/src\nproject/src/main.rs\n"
    );
    assert_eq!(
        fails(&mut shell, "find -bogus x"),
        "find: unknown predicate '-bogus'\n"
    );
}

#[test]
fn globs() {
    let mut shell = Shell::new();
    assert_eq!(ok(&mut shell, "echo *.txt"), "notes.txt\n");
    assert_eq!(ok(&mut shell, "echo proj*"), "project project.md\n");
    assert_eq!(
        ok(&mut shell, "echo /var/log/*.log"),
        "/var/log/auth.log /var/log/syslog.log\n"
    );
    assert_eq!(ok(&mut shell, "echo */*.md"), "project/README.md\n");
    assert_eq!(ok(&mut shell, "echo *.none '*.txt'"), "*.none *.txt\n");
    assert_eq!(ok(&mut shell, "echo .b*"), ".bashrc\n");
    ok(&mut shell, "rm /var/log/*.log");
    assert_eq!(ok(&mut shell, "ls /var/log"), "");
}

#[test]
fn sequences() {
    let mut shell = Shell::new();
    assert_eq!(
        shell
            .run("cat nope && echo yes || echo no")
            .stream(Stream::Stdout),
        "no\n"
    );
    assert_eq!(ok(&mut shell, "echo a; echo b && echo c"), "a\nb\nc\n");
    assert_eq!(shell.run("cat nope; echo $?").stream(Stream::Stdout), "1\n");
    assert_eq!(fails(&mut shell, "nope"), "bash: nope: command not found\n");
    assert_eq!(shell.run("nope").status, 127);
    assert_eq!(
        fails(&mut shell, "echo 'open"),
        "bash: unexpected end of line while looking for the matching `'`\n"
    );
    ok(&mut shell, "export GREETING=hi");
    assert_eq!(ok(&mut shell, "echo $GREETING ~"), "hi /home/guest\n");
    assert!(ok(&mut shell, "env").contains("GREETING=hi\n"));

    let output = shell.run("echo before; clear; echo after");
    assert!(output.clear);
    assert_eq!(output.text(), "after\n");

    assert_eq!(
        shell.history().first().map(String::as_str),
        Some("cat nope && echo yes || echo no")
    );
    assert!(ok(&mut shell, "history").contains("    2  echo a; echo b && echo c\n"));
    assert!(ok(&mut shell, "help").contains("status"));
}

#[test]
fn changes() {
    let mut shell = Shell::new();
    assert!(shell.changes().unwrap().is_empty());
    assert_eq!(ok(&mut shell, "status"), "nothing staged\n");

    ok(&mut shell, "echo new > new.txt");
    ok(&mut shell, "echo more >> notes.txt");
    ok(&mut shell, "rm /etc/passwd");
    ok(&mut shell, "mv project/README.md project/READ.md");
    ok(&mut shell, "chmod +x project/run.sh");
    ok(&mut shell, "mkdir docs");
    ok(&mut shell, "rm project.md; mkdir project.md");

    let changes = shell.changes().unwrap();
    let find = |path: &str| {
        changes
            .iter()
            .find(|change| change.path == path)
            .unwrap_or_else(|| panic!("{path} in {changes:?}"))
    };

    let new = find("/home/guest/new.txt");
    assert_eq!(new.kind, ChangeKind::Added);
    assert_eq!(new.before, None);
    assert_eq!(
        new.after.as_ref().map(|entry| &entry.body),
        Some(&Body::Text(String::from("new\n")))
    );
    assert_eq!(new.after.as_ref().and_then(|entry| entry.mode), Some(0o644));

    let notes = find("/home/guest/notes.txt");
    assert_eq!(notes.kind, ChangeKind::Modified);
    let Some(Body::Text(after)) = notes.after.as_ref().map(|entry| &entry.body) else {
        panic!("{notes:?}");
    };
    assert!(after.ends_with("more\n"));

    assert_eq!(find("/etc/passwd").kind, ChangeKind::Removed);
    let moved = find("/home/guest/project/READ.md");
    assert_eq!(
        moved.kind,
        ChangeKind::Moved {
            from: String::from("/home/guest/project/README.md")
        }
    );
    // Only moved, so it is the same on both sides.
    let before = moved.before.as_ref().map(|entry| &entry.body);
    assert!(matches!(before, Some(Body::Text(_))), "{moved:?}");
    assert_eq!(before, moved.after.as_ref().map(|entry| &entry.body));
    assert_eq!(
        find("/home/guest/project/run.sh").kind,
        ChangeKind::Metadata
    );
    assert_eq!(find("/home/guest/docs").kind, ChangeKind::Added);
    assert_eq!(find("/home/guest/project.md").kind, ChangeKind::Retyped);

    let status = ok(&mut shell, "status");
    assert!(status.contains("A  /home/guest/new.txt\n"), "{status}");
    assert!(status.contains("A  /home/guest/docs/\n"), "{status}");
    assert!(status.contains("M  /home/guest/notes.txt\n"), "{status}");
    assert!(status.contains("D  /etc/passwd\n"), "{status}");
    assert!(
        status.contains("R  /home/guest/project/README.md -> /home/guest/project/READ.md\n"),
        "{status}"
    );
    assert!(
        status.contains("m  /home/guest/project/run.sh (mode 644 -> 755)\n"),
        "{status}"
    );
    assert!(status.contains("T  /home/guest/project.md\n"), "{status}");

    let diff = ok(&mut shell, "diff");
    assert!(
        diff.contains(
            "diff /home/guest/new.txt /home/guest/new.txt\n\
             new file mode 644\n\
             --- /dev/null\n\
             +++ b/home/guest/new.txt\n\
             @@ -0,0 +1 @@\n\
             +new\n"
        ),
        "{diff}"
    );
    assert!(diff.contains("+more\n"), "{diff}");
    assert!(diff.contains("old mode 644\nnew mode 755\n"), "{diff}");
    assert!(
        diff.contains("was symbolic link to project/README.md, now directory\n"),
        "{diff}"
    );
}

#[test]
fn applying() {
    let mut shell = Shell::new();
    ok(
        &mut shell,
        "mkdir -p work && cd work && echo kept > kept.txt",
    );
    assert!(ok(&mut shell, "apply").starts_with("applied "));
    assert_eq!(ok(&mut shell, "status"), "nothing staged\n");
    assert_eq!(ok(&mut shell, "cat kept.txt"), "kept\n");

    ok(&mut shell, "rm kept.txt && mkdir -p deeper && cd deeper");
    assert_eq!(shell.prompt(), "guest@terrarium:~/work/deeper$ ");

    let output = shell.run("reset");
    assert_eq!(output.status, 0);
    assert_eq!(
        output.stream(Stream::Stderr),
        "bash: /home/guest/work/deeper is gone, now in /home/guest/work\n"
    );
    assert_eq!(shell.prompt(), "guest@terrarium:~/work$ ");
    assert_eq!(ok(&mut shell, "cat kept.txt"), "kept\n");
    assert!(shell.changes().unwrap().is_empty());
}

#[test]
fn completion() {
    let shell = Shell::new();
    let complete = |line: &str| {
        let completions = shell.complete(line, line.len());
        (completions.start, completions.candidates)
    };

    assert_eq!(
        complete("c"),
        (
            0,
            vec![
                String::from("cat "),
                String::from("cd "),
                String::from("chmod "),
                String::from("clear "),
                String::from("cp ")
            ]
        )
    );
    assert_eq!(
        complete("echo a; he"),
        (8, vec![String::from("head "), String::from("help ")])
    );
    assert_eq!(
        complete("cat pro"),
        (
            4,
            vec![String::from("project/"), String::from("project.md ")]
        )
    );
    assert_eq!(
        complete("cat project/s"),
        (4, vec![String::from("project/src/")])
    );
    assert_eq!(complete("ls ~/.b"), (3, vec![String::from("~/.bashrc ")]));
    assert_eq!(complete("ls /e"), (3, vec![String::from("/etc/")]));
    assert_eq!(complete("ls /bi"), (3, vec![String::from("/bin/")]));
    assert_eq!(complete("ls nothing"), (3, Vec::new()));
    assert_eq!(
        complete("ls project/src/").1,
        vec![String::from("project/src/main.rs ")]
    );

    let all = complete("ls ").1;
    assert_eq!(all, ["README ", "notes.txt ", "project/", "project.md "]);

    let middle = shell.complete("cat pro other", 7);
    assert_eq!(middle.start, 4);
    assert_eq!(middle.candidates.len(), 2);
    assert!(shell.complete("cat", 99).candidates.is_empty());
}

#[test]
fn completion_escapes() {
    let mut shell = Shell::new();
    ok(&mut shell, "touch 'with space'");
    assert_eq!(
        shell.complete("cat wi", 6).candidates,
        [String::from("with\\ space ")]
    );
    assert_eq!(ok(&mut shell, "cat with\\ space"), "");
}

#[test]
fn dates() {
    let clock = Clock::manual();
    let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
    clock.set(at(951_782_400)).unwrap();
    let mut shell = Shell::with_clock(&clock);

    let long = ok(&mut shell, "ls -l notes.txt");
    assert!(long.contains(" Feb 29 00:00 notes.txt\n"), "{long}");
    let stat = ok(&mut shell, "stat notes.txt");
    assert!(
        stat.ends_with("Modify: 2000-02-29 00:00:00\nChange: 2000-02-29 00:00:00\n"),
        "{stat}"
    );

    clock.set(at(1_797_478_324)).unwrap();
    ok(&mut shell, "chmod 600 notes.txt");
    let stat = ok(&mut shell, "stat notes.txt");
    assert!(
        stat.ends_with("Modify: 2000-02-29 00:00:00\nChange: 2026-12-17 03:32:04\n"),
        "{stat}"
    );
}

#[test]
fn touching() {
    let clock = Clock::manual();
    let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
    clock.set(at(951_782_400)).unwrap();
    let mut shell = Shell::with_clock(&clock);

    clock.set(at(1_797_478_324)).unwrap();
    ok(&mut shell, "touch notes.txt project");

    for path in ["notes.txt", "project"] {
        let stat = ok(&mut shell, &format!("stat {path}"));
        assert!(stat.contains("Modify: 2026-12-17 03:32:04\n"), "{stat}");
    }

    assert!(ok(&mut shell, "cat notes.txt").starts_with("- water"));
    assert_eq!(
        ok(&mut shell, "status"),
        "m  /home/guest/notes.txt (times)\nm  /home/guest/project (times)\n"
    );
    ok(&mut shell, "apply");
    let long = ok(&mut shell, "ls -l notes.txt");
    assert!(long.contains(" Dec 17 03:32 notes.txt\n"), "{long}");
}

#[test]
fn copying_over() {
    let mut shell = Shell::new();
    ok(&mut shell, "cp notes.txt project/run.sh");
    ok(&mut shell, "chmod 755 project/run.sh");
    ok(&mut shell, "cp /etc/hostname project/run.sh");
    assert_eq!(ok(&mut shell, "cat project/run.sh"), "terrarium\n");
    assert!(ok(&mut shell, "stat project/run.sh").contains("(0755/"));

    // Through a link, which stays one.
    ok(&mut shell, "cp /etc/hostname project.md");
    assert_eq!(ok(&mut shell, "readlink project.md"), "project/README.md\n");
    assert_eq!(ok(&mut shell, "cat project/README.md"), "terrarium\n");

    // A copied link takes the place of what is there.
    ok(&mut shell, "cp -r /bin notes.txt");
    assert_eq!(ok(&mut shell, "readlink notes.txt"), "usr/bin\n");

    ok(&mut shell, "mkdir -p into/README");
    assert_eq!(
        fails(&mut shell, "cp README into"),
        "cp: cannot create 'into/README': Is a directory\n"
    );

    ok(&mut shell, "cp -r project backup");
    ok(&mut shell, "echo changed > project/Cargo.toml");
    ok(&mut shell, "cp -r project/. backup");
    assert_eq!(ok(&mut shell, "cat backup/Cargo.toml"), "changed\n");
}

#[test]
fn copying_onto_itself() {
    let mut shell = Shell::new();
    ok(&mut shell, "ln README hard");
    ok(&mut shell, "ln -s README soft");
    let before = ok(&mut shell, "cat README");

    for (from, to) in [
        ("README", "README"),
        ("README", "./README"),
        ("README", "."),
        ("README", "hard"),
        ("README", "soft"),
        ("soft", "README"),
    ] {
        for flags in ["", "-r "] {
            let error = fails(&mut shell, &format!("cp {flags}{from} {to}"));
            assert!(error.ends_with(" are the same file\n"), "{error}");
        }
    }

    assert_eq!(
        fails(&mut shell, "cp README hard"),
        "cp: 'README' and 'hard' are the same file\n"
    );
    assert_eq!(ok(&mut shell, "cat README"), before);
    assert_eq!(ok(&mut shell, "readlink soft"), "README\n");
}

#[test]
fn exports() {
    let mut shell = Shell::new();
    assert!(ok(&mut shell, "export").contains("declare -x USER=\"guest\"\n"));
}
