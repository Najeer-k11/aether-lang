//! Checks the file explorer in `apps/files`: how it sorts and splits names, and
//! that all of it still compiles.

use std::fs;
use std::path::PathBuf;

use aetherc::interp::{Options, Output};

const HERE: &str = env!("CARGO_MANIFEST_DIR");

/// The modules of the app
fn modules() -> Vec<(String, String)> {
    let dir = PathBuf::from(HERE).join("../apps/files/src");
    let mut found: Vec<(String, String)> = (fs::read_dir(dir).unwrap())
        .map(|e| e.unwrap().path())
        .map(|p| (format!("files.{}", p.file_stem().unwrap().to_string_lossy()), fs::read_to_string(&p).unwrap()))
        .collect();
    found.sort();
    found
}

fn with_library(modules: &[(String, String)]) -> Vec<(String, &str)> {
    let mut sources: Vec<(String, &str)> = modules.iter().map(|(name, src)| (name.clone(), src.as_str())).collect();
    let more = aetherc::library_for(&sources);
    sources.extend(more.iter().map(|(module, _, code)| (module.to_string(), *code)));
    sources
}

#[test]
fn app_compiles() {
    let modules = modules();
    let sources = with_library(&modules);
    let files: Vec<String> = sources.iter().map(|(module, _)| module.clone()).collect();
    let (analysis, code) = aetherc::native(&sources, &files);
    let messages: Vec<String> = analysis.errors.iter().map(|(i, e)| format!("{}: {}", files[*i], e.message)).collect();
    assert!(code.is_some(), "{}", messages.join("\n"));
}

/// Folders are read on other threads. If gcc has the tool that looks for races,
/// there must be none.
#[test]
#[cfg(target_os = "linux")]
fn folders() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut modules = modules();
    modules.retain(|(name, _)| name == "files.disk");
    modules.push(("files.main".into(), fs::read_to_string(format!("{HERE}/tests/programs/folders.ae")).unwrap()));
    let sources = with_library(&modules);
    let files: Vec<String> = sources.iter().map(|(module, _)| module.clone()).collect();
    let (analysis, code) = aetherc::native(&sources, &files);
    let messages: Vec<&str> = analysis.errors.iter().map(|(_, e)| e.message.as_str()).collect();
    let code = code.unwrap_or_else(|| panic!("{}", messages.join("\n")));
    let place = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("folders-{}", std::process::id()));
    let mut built = 0;
    for (name, more) in [("plain", &["-O2"][..]), ("watched", &["-O1", "-g", "-fsanitize=thread"])] {
        let folder = place.join(name);
        fs::create_dir_all(folder.join("inside")).unwrap();
        for file in ["file 10", "file 2", ".hidden"] {
            fs::write(folder.join(file), "x").unwrap();
        }
        fs::create_dir_all(folder.join("inside/deeper/file folder")).unwrap();
        fs::create_dir_all(folder.join("inside/.secret")).unwrap();
        for (n, file) in ["inside/File 11.txt", "inside/file 9.txt", "inside/deeper/my file", "inside/.secret/file"].iter().enumerate() {
            fs::write(folder.join(file), "x".repeat(n + 1)).unwrap();
        }
        // A link that leads in a circle
        std::os::unix::fs::symlink(&folder, folder.join("inside/file circle")).unwrap();
        let program = place.join(format!("{name}-program"));
        let mut command = Command::new("gcc");
        command.args(aetherc::native::FLAGS).args(more).arg("-o").arg(&program).args(["-x", "c", "-", "-lm"]);
        let Ok(mut child) = command.stdin(Stdio::piped()).stderr(Stdio::null()).spawn() else { continue };
        child.stdin.take().unwrap().write_all(code.code.as_bytes()).unwrap();
        if !child.wait().unwrap().success() {
            continue;
        }
        built += 1;
        let got = Command::new(&program).arg(&folder).output().unwrap();
        let errors = String::from_utf8_lossy(&got.stderr);
        assert!(got.status.success() && errors.is_empty(), "{}\n{errors}", got.status);
        let wanted = "2: No such file or directory\ninside true\nfile 2 false\nfile 10 false\n\
            changed: false\nchanged: true\nchanged: false\ninside true\nfile 3 true\nfile 10 false\nfile 2 false\n\
            5 in 5 folders, more: false\n  inside/file 9.txt | file 9.txt | 2 B\n  inside/File 11.txt | file 11.txt | 1 B\n  \
            inside/file circle | file circle | folder\n  inside/deeper/file folder | file folder | folder\n  \
            inside/deeper/my file | my file | 3 B\n  inside/deeper/my file\n  inside/file 9.txt\n  inside/File 11.txt\n1\n\
            6 in 6 folders, more: false\n  inside/file 9.txt | file 9.txt | 2 B\n  inside/File 11.txt | file 11.txt | 1 B\n  \
            inside/file circle | file circle | folder\n  inside/.secret/file | file | 4 B\n  \
            inside/deeper/file folder | file folder | folder\n  inside/deeper/my file | my file | 3 B\n  \
            inside/.secret/file\n  inside/deeper/my file\n  inside/file 9.txt\n  inside/File 11.txt\n1\n\
            0 in 5 folders, more: false\n0\n";
        assert_eq!(String::from_utf8_lossy(&got.stdout), wanted);
    }
    fs::remove_dir_all(&place).unwrap();
    if built == 0 {
        eprintln!("skipped: there is no gcc");
    }
}

#[test]
fn names() {
    let mut modules = modules();
    // The one that doesn't need a window
    modules.retain(|(name, _)| name == "files.disk");
    modules.push(("files.main".into(), fs::read_to_string(format!("{HERE}/tests/programs/files.ae")).unwrap()));
    let sources = with_library(&modules);
    let options = Options { output: Output::Captured, steps: None };
    let (analysis, outcome) = aetherc::run(&sources, vec!["files".into()], options);
    let messages: Vec<&str> = analysis.errors.iter().map(|(_, e)| e.message.as_str()).collect();
    let outcome = outcome.unwrap_or_else(|| panic!("{}", messages.join("\n")));
    assert!(outcome.trap.is_none(), "{:?}", outcome.trap);
    if std::env::var_os("AETHER_BLESS").is_some() {
        fs::write(format!("{HERE}/tests/programs/files.txt"), &outcome.stdout).unwrap();
    }
    let wanted = fs::read_to_string(format!("{HERE}/tests/programs/files.txt")).unwrap();
    assert_eq!(outcome.stdout, wanted);
}
