use crate::shell::{Body, ChangeKind, Os, Shell, Stream};

fn shell() -> Shell {
    let mut shell = Shell::new();
    shell.switch(Os::Windows);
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

/// The names `dir /b` lists.
fn names(shell: &mut Shell, dir: &str) -> String {
    ok(shell, &format!("dir /b {dir}"))
}

#[test]
fn navigation() {
    let mut shell = shell();
    assert_eq!(shell.prompt(), r"C:\Users\guest>");
    assert_eq!(ok(&mut shell, "cd"), "C:\\Users\\guest\n");

    ok(&mut shell, r"cd projects\GARDEN\src");
    assert_eq!(shell.prompt(), r"C:\Users\guest\Projects\garden\src>");
    ok(&mut shell, r"cd ..\..");
    assert_eq!(shell.prompt(), r"C:\Users\guest\Projects>");

    ok(&mut shell, r"cd \");
    assert_eq!(shell.prompt(), r"C:\>");
    ok(&mut shell, "cd program files");
    assert_eq!(shell.prompt(), r"C:\Program Files>");
    ok(&mut shell, "cd /d c:/windows/system32/DRIVERS");
    assert_eq!(shell.prompt(), r"C:\Windows\System32\drivers>");
    ok(&mut shell, "cd %USERPROFILE%");
    assert_eq!(ok(&mut shell, "echo %CD%"), "C:\\Users\\guest\n");

    ok(&mut shell, r"cd Desktop\garden");
    assert_eq!(shell.prompt(), r"C:\Users\guest\Desktop\garden>");
    assert_eq!(names(&mut shell, "src"), "main.rs\n");
    ok(&mut shell, "cd ..");
    assert_eq!(shell.prompt(), r"C:\Users\guest\Desktop>");

    ok(&mut shell, "c:");
    assert_eq!(
        fails(&mut shell, "d:"),
        "The system cannot find the drive specified.\n"
    );
    assert_eq!(
        fails(&mut shell, "cd nowhere"),
        "The system cannot find the path specified.\n"
    );
    assert_eq!(
        fails(&mut shell, r"cd ..\README.txt"),
        "The directory name is invalid.\n"
    );
    assert_eq!(
        fails(&mut shell, "frobnicate"),
        "'frobnicate' is not recognized as an internal or external command,\n\
         operable program or batch file.\n"
    );
    assert_eq!(ok(&mut shell, "echo %ERRORLEVEL%"), "9009\n");
}

#[test]
fn listing() {
    let mut shell = shell();
    assert_eq!(
        names(&mut shell, ""),
        "AppData\nDesktop\nDocuments\nProjects\nREADME.txt\n"
    );
    assert_eq!(names(&mut shell, "documents"), "Budget.csv\nnotes.txt\n");
    assert_eq!(names(&mut shell, "*.TXT"), "README.txt\n");
    assert_eq!(
        names(&mut shell, r"Documents\*.*"),
        "Budget.csv\nnotes.txt\n"
    );
    assert_eq!(names(&mut shell, "readme.txt"), "README.txt\n");

    let listing = ok(&mut shell, "dir");
    assert!(
        listing.contains(" Directory of C:\\Users\\guest\n"),
        "{listing}"
    );
    assert!(listing.contains("    <DIR>          .\n"), "{listing}");
    assert!(listing.contains("    <DIR>          ..\n"), "{listing}");
    assert!(
        listing.contains("    <DIR>          Documents\n"),
        "{listing}"
    );
    assert!(listing.contains("    1 File(s) "), "{listing}");
    assert!(listing.contains("    6 Dir(s)\n"), "{listing}");

    let listing = ok(&mut shell, r"dir C:\");
    assert!(
        listing.contains("<SYMLINKD>     Documents and Settings [C:\\Users]\n"),
        "{listing}"
    );
    assert!(!listing.contains("<DIR>          .\n"), "{listing}");

    let listing = ok(&mut shell, r"dir Desktop");
    assert!(
        listing.contains("<SYMLINKD>     garden [..\\Projects\\garden]\n"),
        "{listing}"
    );
    assert!(listing.contains("             37 To do.txt\n"), "{listing}");

    let listing = ok(&mut shell, r"dir Projects\garden\src");
    assert!(listing.contains("    1 File(s)  "), "{listing}");

    assert_eq!(fails(&mut shell, "dir *.exe"), "File Not Found\n");
    assert_eq!(fails(&mut shell, "dir nope"), "File Not Found\n");
    assert_eq!(fails(&mut shell, "dir /z"), "Invalid switch - \"z\".\n");

    shell.set_width(30);
    let wide = ok(&mut shell, "dir /w Documents");
    assert!(wide.contains("[.]"), "{wide}");
    assert!(wide.contains("Budget.csv"), "{wide}");
}

#[test]
fn files() {
    let mut shell = shell();
    ok(&mut shell, "echo hello > a.txt");
    ok(&mut shell, "echo there  you>>a.txt");
    assert_eq!(ok(&mut shell, "type A.TXT"), "hello\nthere  you\n");
    assert_eq!(
        ok(&mut shell, r#"echo "quoted" ^& %USERNAME%"#),
        "\"quoted\" & guest\n"
    );
    assert_eq!(ok(&mut shell, "echo"), "ECHO is on.\n");
    assert_eq!(ok(&mut shell, "echo."), "\n");
    assert_eq!(ok(&mut shell, "echo.dotted"), "dotted\n");
    ok(&mut shell, "echo. > blank.txt");
    assert_eq!(ok(&mut shell, "type blank.txt"), "\n");
    assert_eq!(
        ok(&mut shell, r"type Documents\*.csv"),
        "item,amount\nseeds,12\nsoil,30\npots,18\n"
    );

    assert_eq!(
        fails(&mut shell, "type nope"),
        "The system cannot find the file specified.\n"
    );
    assert_eq!(
        fails(&mut shell, r"type nowhere\nope"),
        "The system cannot find the path specified.\n"
    );
    assert_eq!(fails(&mut shell, "type Documents"), "Access is denied.\n");
    assert_eq!(
        fails(&mut shell, r"echo x > nowhere\file"),
        "The system cannot find the path specified.\n"
    );
}

#[test]
fn directories() {
    let mut shell = shell();
    ok(&mut shell, r"md one two\three");
    assert_eq!(names(&mut shell, "two"), "three\n");
    assert_eq!(
        fails(&mut shell, "mkdir ONE"),
        "A subdirectory or file ONE already exists.\n"
    );

    ok(&mut shell, "rd one");
    assert_eq!(fails(&mut shell, "rd two"), "The directory is not empty.\n");
    ok(&mut shell, "rd /s /q TWO");
    assert_eq!(
        fails(&mut shell, "rmdir two"),
        "The system cannot find the file specified.\n"
    );
    assert_eq!(
        fails(&mut shell, "rd README.txt"),
        "The directory name is invalid.\n"
    );

    ok(&mut shell, r"cd Projects\garden");
    assert_eq!(
        fails(&mut shell, r"rd /s %USERPROFILE%\Projects"),
        "The process cannot access the file because it is being used by another process.\n"
    );
}

#[test]
fn copying_and_moving() {
    let mut shell = shell();
    assert_eq!(
        ok(&mut shell, r"copy Documents\notes.txt"),
        "        1 file(s) copied.\n"
    );
    assert_eq!(
        ok(&mut shell, "type notes.txt"),
        ok(&mut shell, r"type Documents\notes.txt")
    );

    ok(&mut shell, "md backup");
    assert_eq!(
        ok(&mut shell, r"copy Documents backup"),
        "Budget.csv\nnotes.txt\n        2 file(s) copied.\n"
    );
    assert_eq!(names(&mut shell, "backup"), "Budget.csv\nnotes.txt\n");

    ok(&mut shell, r"copy backup\*.* all.txt");
    assert!(ok(&mut shell, "type all.txt").starts_with("item,amount\n"));

    let output = shell.run("copy notes.txt NOTES.TXT");
    assert_eq!(
        output.stream(Stream::Stderr),
        "The file cannot be copied onto itself.\n"
    );
    assert_eq!(output.stream(Stream::Stdout), "        0 file(s) copied.\n");

    assert_eq!(
        ok(&mut shell, r"move backup\*.csv ."),
        "        1 file(s) moved.\n"
    );
    assert_eq!(names(&mut shell, "*.csv"), "Budget.csv\n");
    assert_eq!(
        ok(&mut shell, r"move backup Documents"),
        "        1 dir(s) moved.\n"
    );
    assert_eq!(names(&mut shell, r"Documents\backup"), "notes.txt\n");
    assert_eq!(
        fails(&mut shell, "move nope there"),
        "The system cannot find the file specified.\n"
    );

    ok(&mut shell, "ren budget.csv money.csv");
    ok(&mut shell, "ren readme.txt Welcome.txt");
    assert_eq!(
        names(&mut shell, "*.txt"),
        "all.txt\nnotes.txt\nWelcome.txt\n"
    );
    assert_eq!(
        fails(&mut shell, "ren all.txt NOTES.txt"),
        "A duplicate file name exists, or the file cannot be found.\n"
    );
    assert_eq!(
        fails(&mut shell, r"ren all.txt Documents\all.txt"),
        "The syntax of the command is incorrect.\n"
    );

    ok(&mut shell, "del all.txt money.csv");
    ok(&mut shell, r"del /q Documents\backup");
    assert_eq!(names(&mut shell, r"Documents\backup"), "");
    assert_eq!(
        fails(&mut shell, "del nope.txt"),
        "Could Not Find C:\\Users\\guest\\nope.txt\n"
    );
}

#[test]
fn links() {
    let mut shell = shell();
    assert_eq!(
        ok(&mut shell, r"mklink /d garden Projects\garden"),
        "symbolic link created for garden <<===>> Projects\\garden\n"
    );
    assert_eq!(names(&mut shell, r"garden\src"), "main.rs\n");
    assert_eq!(
        ok(&mut shell, r"mklink readme Projects\garden\README.md"),
        "symbolic link created for readme <<===>> Projects\\garden\\README.md\n"
    );
    assert!(ok(&mut shell, "type readme").starts_with("# garden\n"));
    assert_eq!(
        ok(&mut shell, "mklink /h hard README.txt"),
        "Hardlink created for hard <<===>> README.txt\n"
    );
    assert_eq!(
        fails(&mut shell, "mklink /d garden Documents"),
        "Cannot create a file when that file already exists.\n"
    );
    assert!(
        shell
            .run("mklink")
            .text()
            .starts_with("Creates a symbolic link.\n")
    );

    // Removing a link to a directory removes the link, not what is in it.
    ok(&mut shell, "rd garden");
    assert_eq!(names(&mut shell, r"Projects\garden\src"), "main.rs\n");
}

#[test]
fn trees() {
    let mut shell = shell();
    assert_eq!(
        ok(&mut shell, "tree /f projects"),
        concat!(
            "Folder PATH listing\n",
            "Volume serial number is 7E44-1F2A\n",
            "C:\\USERS\\GUEST\\PROJECTS\n",
            "└───garden\n",
            "    │   Cargo.toml\n",
            "    │   README.md\n",
            "    │\n",
            "    └───src\n",
            "            main.rs\n",
            "\n",
        )
    );
    assert_eq!(
        ok(&mut shell, "tree /a Desktop"),
        "Folder PATH listing\n\
         Volume serial number is 7E44-1F2A\n\
         C:\\USERS\\GUEST\\DESKTOP\n\
         \\---garden\n"
    );
    assert!(ok(&mut shell, r"tree Projects\garden\src").ends_with("No subfolders exist \n"));
    assert_eq!(
        fails(&mut shell, "tree nope"),
        "Invalid path - C:\\USERS\\GUEST\\NOPE\n"
    );
}

#[test]
fn environment() {
    let mut shell = shell();
    assert_eq!(
        ok(&mut shell, "set user"),
        "USERNAME=guest\nUSERPROFILE=C:\\Users\\guest\n"
    );
    ok(&mut shell, "set Plant=fern");
    assert_eq!(ok(&mut shell, "echo %plant% %PLANT%"), "fern fern\n");
    ok(&mut shell, "set plant=");
    assert_eq!(ok(&mut shell, "echo %plant%"), "%plant%\n");
    assert_eq!(
        fails(&mut shell, "set plant"),
        "Environment variable plant not defined\n"
    );
}

#[test]
fn sequences() {
    let mut shell = shell();
    assert_eq!(
        ok(&mut shell, "cd Documents & cd"),
        "C:\\Users\\guest\\Documents\n"
    );
    assert_eq!(
        shell
            .run("type nope && echo no || echo yes")
            .stream(Stream::Stdout),
        "yes\n"
    );
    assert_eq!(
        ok(&mut shell, "md x && cd x && cd"),
        "C:\\Users\\guest\\Documents\\x\n"
    );
    assert_eq!(
        fails(&mut shell, "dir | more"),
        "syntax error: pipes are not supported\n"
    );
    assert_eq!(shell.history().len(), 4);
}

#[test]
fn changes() {
    let mut shell = shell();
    assert_eq!(ok(&mut shell, "status"), "nothing staged\n");

    ok(&mut shell, r"echo fresh > Documents\new.txt");
    ok(&mut shell, r"echo more >> Documents\notes.txt");
    ok(&mut shell, "ren README.txt Welcome.txt");
    ok(&mut shell, r"rd /s /q Projects");

    let changes = shell.changes().unwrap();
    let added = changes
        .iter()
        .find(|change| change.path == r"C:\Users\guest\Documents\new.txt")
        .unwrap();
    assert_eq!(added.kind, ChangeKind::Added);
    assert_eq!(
        added.after.as_ref().unwrap().body,
        Body::Text(String::from("fresh\n"))
    );
    assert_eq!(added.after.as_ref().unwrap().mode, None);

    // A file that was only renamed is the same on both sides.
    let renamed = changes
        .iter()
        .find(|change| change.path == r"C:\Users\guest\Welcome.txt")
        .unwrap();
    let before = &renamed.before.as_ref().unwrap().body;
    assert!(matches!(before, Body::Text(text) if text.starts_with("Welcome")));
    assert_eq!(
        Some(before),
        renamed.after.as_ref().map(|entry| &entry.body)
    );

    let status = ok(&mut shell, "status");
    assert!(
        status.contains("A  C:\\Users\\guest\\Documents\\new.txt\n"),
        "{status}"
    );
    assert!(
        status.contains("M  C:\\Users\\guest\\Documents\\notes.txt\n"),
        "{status}"
    );
    assert!(
        status.contains("R  C:\\Users\\guest\\README.txt -> C:\\Users\\guest\\Welcome.txt\n"),
        "{status}"
    );
    assert!(
        status.contains("D  C:\\Users\\guest\\Projects/\n"),
        "{status}"
    );

    let diff = ok(&mut shell, "diff");
    assert!(
        diff.contains(
            "--- a/Users/guest/Documents/notes.txt\n+++ b/Users/guest/Documents/notes.txt\n"
        ),
        "{diff}"
    );
    assert!(diff.contains("+more\n"), "{diff}");
    assert!(
        diff.contains("--- /dev/null\n+++ b/Users/guest/Documents/new.txt\n"),
        "{diff}"
    );
}

#[test]
fn applying() {
    let mut shell = shell();
    ok(&mut shell, "md garden");
    ok(&mut shell, r"echo x > garden\bed.txt");
    let applied = ok(&mut shell, "apply");
    assert!(applied.starts_with("applied "), "{applied}");
    assert_eq!(ok(&mut shell, "status"), "nothing staged\n");
    assert_eq!(names(&mut shell, "garden"), "bed.txt\n");

    ok(&mut shell, "md elsewhere");
    ok(&mut shell, "cd elsewhere");
    let output = shell.run("reset");
    assert_eq!(output.status, 0);
    assert_eq!(
        output.stream(Stream::Stderr),
        "C:\\Users\\guest\\elsewhere is gone, now in C:\\Users\\guest\n"
    );
    assert_eq!(shell.prompt(), r"C:\Users\guest>");
    assert_eq!(names(&mut shell, "garden"), "bed.txt\n");
}

#[test]
fn renaming_by_case() {
    let mut shell = shell();
    ok(&mut shell, "ren readme.txt ReadMe.txt");
    assert_eq!(names(&mut shell, "*.txt"), "ReadMe.txt\n");
    assert!(ok(&mut shell, "type README.TXT").starts_with("Welcome"));
    let status = ok(&mut shell, "status");
    assert!(
        status.contains("R  C:\\Users\\guest\\README.txt -> C:\\Users\\guest\\ReadMe.txt\n"),
        "{status}"
    );

    ok(&mut shell, "apply");
    assert_eq!(ok(&mut shell, "status"), "nothing staged\n");
    assert_eq!(names(&mut shell, "*.txt"), "ReadMe.txt\n");
}

#[test]
fn completion() {
    let shell = shell();

    let completions = shell.complete("di", 2);
    assert_eq!(completions.start, 0);
    assert_eq!(completions.candidates, ["diff ", "dir "]);
    assert_eq!(shell.complete("MK", 2).candidates, ["mkdir ", "mklink "]);

    let completions = shell.complete("cd doc", 6);
    assert_eq!(completions.start, 3);
    assert_eq!(completions.candidates, ["Documents\\"]);

    assert_eq!(
        shell.complete(r"type documents\N", 16).candidates,
        ["documents\\notes.txt "]
    );
    assert_eq!(
        shell.complete(r"type Desktop\t", 14).candidates,
        ["\"Desktop\\To do.txt\" "]
    );
    assert_eq!(
        shell.complete(r"cd \prog", 8).candidates,
        ["\"\\Program Files\\\"", "\\ProgramData\\"]
    );
    assert_eq!(
        shell.complete(r#"cd "\Program Files\T"#, 20).candidates,
        ["\"\\Program Files\\Terrarium\\\""]
    );
}

#[test]
fn switching() {
    let mut shell = Shell::new();
    assert_eq!(shell.os(), Os::Linux);
    ok(&mut shell, "cd project && echo unix > made");

    shell.switch(Os::Windows);
    assert_eq!(shell.os(), Os::Windows);
    assert_eq!(shell.prompt(), r"C:\Users\guest>");
    assert!(shell.history().is_empty());
    assert_eq!(ok(&mut shell, "status"), "nothing staged\n");
    ok(&mut shell, "cd Documents & echo windows > made.txt");

    shell.switch(Os::Macos);
    assert_eq!(shell.prompt(), "guest@terrarium ~ % ");
    assert!(shell.history().is_empty());
    assert_eq!(ok(&mut shell, "status"), "nothing staged\n");
    ok(&mut shell, "echo macos > MADE");

    shell.switch(Os::Linux);
    assert_eq!(shell.prompt(), "guest@terrarium:~/project$ ");
    assert_eq!(ok(&mut shell, "cat made"), "unix\n");
    assert_eq!(shell.changes().unwrap().len(), 1);
    assert_eq!(
        shell.history(),
        ["cd project && echo unix > made", "cat made"]
    );

    shell.switch(Os::Windows);
    assert_eq!(shell.prompt(), r"C:\Users\guest\Documents>");
    assert_eq!(ok(&mut shell, "type made.txt"), "windows\n");

    shell.switch(Os::Macos);
    assert_eq!(ok(&mut shell, "cat made"), "macos\n");
    assert_eq!(shell.history(), ["status", "echo macos > MADE", "cat made"]);
}

#[test]
fn copying_over() {
    let mut shell = shell();

    for flags in ["", "/y "] {
        ok(&mut shell, "echo old text, longer > there.txt");
        ok(&mut shell, "echo new> new.txt");
        assert_eq!(
            ok(&mut shell, &format!("copy {flags}new.txt THERE.txt")),
            "        1 file(s) copied.\n"
        );
        assert_eq!(ok(&mut shell, "type there.txt"), "new\n");
    }

    assert_eq!(names(&mut shell, "there.txt"), "there.txt\n");

    ok(&mut shell, r"copy Documents\*.* there.txt");
    assert!(ok(&mut shell, "type there.txt").starts_with("item,amount\n"));

    ok(&mut shell, r"md into\new.txt");
    assert_eq!(
        fails(&mut shell, "copy new.txt into"),
        "Access is denied.\n"
    );

    ok(&mut shell, "mklink /h hard.txt new.txt");
    ok(&mut shell, "mklink soft.txt new.txt");

    for to in ["new.txt", "hard.txt", "soft.txt"] {
        assert_eq!(
            fails(&mut shell, &format!("copy new.txt {to}")),
            "The file cannot be copied onto itself.\n"
        );
    }

    assert_eq!(ok(&mut shell, "type new.txt"), "new\n");
}

#[test]
fn dates() {
    let mut shell = shell();
    let dir = ok(&mut shell, "dir README.txt");
    assert!(dir.contains("12/17/2026  03:32    "), "{dir}");
}
