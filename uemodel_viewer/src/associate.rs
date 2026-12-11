//! Makes this app the program that opens model files, for the current user.
//!
//! Everything goes under `HKEY_CURRENT_USER`, so no administrator rights are
//! needed, and it is done with Windows' own `reg.exe`.
//!
//! Windows does not let a program replace a default the user already chose;
//! for those types the user has to confirm in Windows Settings.

use std::{io, path::Path, process::Command};

pub const EXTENSIONS: [&str; 3] = [".uemodel", ".pskx", ".psk"];
const PROG_ID: &str = "UEModelPreviewer.Model";
const APP_NAME: &str = "UEModel Previewer";
const CLASSES: &str = r"HKCU\Software\Classes";
const APP_KEY: &str = r"HKCU\Software\UEModelPreviewer";
const REGISTERED: &str = r"HKCU\Software\RegisteredApplications";

fn command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn reg(args: &[String]) -> io::Result<()> {
    let output = command("reg").args(args).output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_owned()))
    }
}

/// A text value; `None` for the name means the key's default value.
fn query(key: &str, name: Option<&str>) -> Option<String> {
    let mut reg = command("reg");
    reg.args(["query", key]);
    match name {
        Some(name) => reg.args(["/v", name]),
        None => reg.arg("/ve"),
    };
    let output = reg.output().ok().filter(|o| o.status.success())?;
    parse_query(&String::from_utf8_lossy(&output.stdout))
}

fn parse_query(output: &str) -> Option<String> {
    output.lines().find_map(|line| line.split_once("REG_SZ").map(|(_, value)| value.trim().to_owned()))
}

fn add(key: String, name: Option<&str>, data: &str) -> Vec<String> {
    let mut args = vec!["add".to_owned(), key];
    match name {
        Some(name) => args.extend(["/v".to_owned(), name.to_owned()]),
        None => args.push("/ve".to_owned()),
    }
    args.extend(["/t", "REG_SZ", "/d", data, "/f"].map(str::to_owned));
    args
}

fn open_command(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

/// The `reg` calls that register `exe` for every extension.
fn registration(exe: &Path) -> Vec<Vec<String>> {
    let prog = format!(r"{CLASSES}\{PROG_ID}");
    let capabilities = format!(r"{APP_KEY}\Capabilities");
    let mut out = vec![
        add(prog.clone(), None, "Unreal model"),
        add(format!(r"{prog}\DefaultIcon"), None, &format!("\"{}\",0", exe.display())),
        add(format!(r"{prog}\shell\open\command"), None, &open_command(exe)),
        add(capabilities.clone(), Some("ApplicationName"), APP_NAME),
        add(capabilities.clone(), Some("ApplicationDescription"), "Previews Unreal Engine models"),
        add(REGISTERED.to_owned(), Some(APP_NAME), r"Software\UEModelPreviewer\Capabilities"),
    ];
    for extension in EXTENSIONS {
        out.push(add(format!(r"{capabilities}\FileAssociations"), Some(extension), PROG_ID));
        out.push(add(format!(r"{CLASSES}\{extension}"), None, PROG_ID));
        out.push(add(format!(r"{CLASSES}\{extension}\OpenWithProgids"), Some(PROG_ID), ""));
    }
    out
}

/// The program the user picked in Windows for this extension, if any.
fn user_choice(extension: &str) -> Option<String> {
    let key = format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{extension}\UserChoice");
    query(&key, Some("ProgId"))
}

fn is_ours(prog_id: &str, exe: &Path) -> bool {
    // "Open with > Always" records the executable's name instead of our id.
    let by_name = exe.file_name().map(|n| format!(r"Applications\{}", n.to_string_lossy()));
    prog_id == PROG_ID || by_name.is_some_and(|n| prog_id.eq_ignore_ascii_case(&n))
}

#[derive(Debug, Default, PartialEq)]
pub struct Status {
    /// Extensions that open with this app.
    pub ours: Vec<&'static str>,
    /// Registered, but Windows still holds the user's earlier choice.
    pub need_confirmation: Vec<&'static str>,
    /// Registered for a copy of the app somewhere else.
    pub moved: bool,
}

pub fn status() -> Status {
    let mut status = Status::default();
    let Ok(exe) = std::env::current_exe() else { return status };
    let Some(registered) = query(&format!(r"{CLASSES}\{PROG_ID}\shell\open\command"), None) else { return status };
    // `reg` prints other characters in the console's code page, so only
    // plain paths can be compared.
    let expected = open_command(&exe);
    status.moved = expected.is_ascii() && !registered.eq_ignore_ascii_case(&expected);
    for extension in EXTENSIONS {
        match user_choice(extension) {
            Some(chosen) if is_ours(&chosen, &exe) => status.ours.push(extension),
            Some(_) => status.need_confirmation.push(extension),
            None if query(&format!(r"{CLASSES}\{extension}"), None).as_deref() == Some(PROG_ID) => status.ours.push(extension),
            None => {}
        }
    }
    status
}

pub fn register() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    registration(&exe).iter().try_for_each(|args| reg(args))
}

/// Undo `register`. Keys that are already gone are not an error.
pub fn unregister() {
    let delete = |args: &[&str]| {
        let _ = command("reg").arg("delete").args(args).arg("/f").output();
    };
    for extension in EXTENSIONS {
        let key = format!(r"{CLASSES}\{extension}");
        if query(&key, None).as_deref() == Some(PROG_ID) {
            delete(&[&key, "/ve"]);
        }
        delete(&[&format!(r"{key}\OpenWithProgids"), "/v", PROG_ID]);
    }
    delete(&[&format!(r"{CLASSES}\{PROG_ID}")]);
    delete(&[APP_KEY]);
    delete(&[REGISTERED, "/v", APP_NAME]);
}

/// The "Default apps" page of Windows Settings, on this app where supported.
pub fn open_windows_settings() -> io::Result<()> {
    let page = format!("ms-settings:defaultapps?registeredAppUser={}", APP_NAME.replace(' ', "%20"));
    command("explorer").arg(page).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_every_extension_with_a_quoted_command() {
        let calls = registration(Path::new(r"C:\My Tools\uemodel-viewer.exe"));
        assert!(calls.iter().any(|c| c.contains(&r#""C:\My Tools\uemodel-viewer.exe" "%1""#.to_owned())));
        for extension in EXTENSIONS {
            assert!(calls.iter().any(|c| c[1] == format!(r"{CLASSES}\{extension}") && c.contains(&PROG_ID.to_owned())));
        }
        assert!(calls.iter().all(|c| c[1].starts_with(r"HKCU\")), "only the current user is changed");
    }

    #[test]
    fn reads_reg_output() {
        let output = "\r\nHKEY_CURRENT_USER\\Software\\X\r\n    (Default)    REG_SZ    \"C:\\a b\\x.exe\" \"%1\"\r\n\r\n";
        assert_eq!(parse_query(output).unwrap(), "\"C:\\a b\\x.exe\" \"%1\"");
        assert_eq!(parse_query("ERROR"), None);
        assert!(is_ours(r"Applications\uemodel-viewer.exe", Path::new("x/uemodel-viewer.exe")));
        assert!(!is_ours("Blender.File", Path::new("x/uemodel-viewer.exe")));
    }
}
