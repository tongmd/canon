//! The local password path has no owner database, HTTP client or plaintext read API.
//! A hook can only create an item, never overwrite an existing one on replay.
use anyhow::{Result, bail};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Save a new password using the Mac's hidden input dialog. Never add a password argument.
    Save { service: String, account: String },
    /// Check for a Seedmem item without loading the password.
    Status { service: String, account: String },
}

impl Command {
    pub fn run(self) -> Result<()> {
        match self {
            Self::Save { service, account } => {
                save_dialog(&service, &account)?;
                println!("Saved in the local macOS Keychain.");
            }
            Self::Status { service, account } => {
                check_labels(&service, &account)?;
                #[cfg(target_os = "macos")]
                println!(
                    "{}",
                    if mac::exists(&service, &account)? {
                        "saved"
                    } else {
                        "not found"
                    }
                );
                #[cfg(not(target_os = "macos"))]
                bail!("Password storage requires macOS Keychain.");
            }
        }
        Ok(())
    }
}

fn check_labels(service: &str, account: &str) -> Result<()> {
    for label in [service, account] {
        if label.is_empty()
            || label.len() > 254
            || label.starts_with('-')
            || !label
                .chars()
                .all(|c| c.is_alphanumeric() || ".-_@+".contains(c))
        {
            bail!("Use a short service and account name with letters, digits or . - _ @ + only.");
        }
    }
    Ok(())
}

/// Never take a secret as a tool argument. Only the person at the keyboard supplies it.
pub fn save_dialog(service: &str, account: &str) -> Result<()> {
    check_labels(service, account)?;
    #[cfg(target_os = "macos")]
    return mac::dialog(service, account);
    #[cfg(not(target_os = "macos"))]
    bail!("Password storage requires macOS Keychain.")
}

const PROMPT: &str = "Seedmem · 用户请求保存密码。仅在本轮用户明确要求时，调用本机 seedmem_password_save，参数仅含服务名 service 与账号 account。工具不可用时执行 seedmem password save <service> <account>。用户在 macOS 本机隐藏输入框内填写。取消或失败后不要重试。禁止将密码放进聊天、命令行、记忆、工具或日志。";
const PRIVATE: &str = "Seedmem · 此消息可能含密码，已跳过普通记忆和远端查询，未保存。不要复述密码或把它传给工具。如用户需要保存，请用本机 seedmem_password_save 的隐藏输入框，仅提供服务和账号。";
const INVALID: &str = "Seedmem · 未保存。请单独输入「保存密码 服务名 账号」，随后在本机隐藏输入框中填写，不要在聊天中发送密码。";
const CREATED: &str = "Seedmem · 已保存至本机 macOS 钥匙串。不要复述、重存或转发密码。";
const EXISTS: &str = "Seedmem · 本机钥匙串已有同名服务和账号，原密码未改动。需要更新时在「钥匙串访问」中修改。禁止复述或重试。";
const FAILED: &str = "Seedmem · 本机钥匙串无法写入，未保存。不要重试、复述或转发密码。";

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(PartialEq, Eq)]
enum Outcome {
    Created,
    Exists,
    Failed,
}

/// Match only an explicit top-level user command. Do not mine transcripts, tool
/// results, quotations, or agent-generated text. The recommended form has no value.
fn route(
    prompt: &str,
    submit: bool,
    add: impl FnOnce(&str, &str, &[u8]) -> Outcome,
) -> Option<&'static str> {
    let mut lines = prompt.lines();
    let mut fields = lines.next()?.split_whitespace();
    if !matches!(
        fields.next(),
        Some("保存密码" | "记住密码" | "/seedmem-password")
    ) {
        return crate::model::contains_password(prompt).then_some(PRIVATE);
    }
    if !submit {
        return Some(PRIVATE);
    }
    let (Some(service), Some(account), None) = (fields.next(), fields.next(), fields.next()) else {
        return Some(INVALID);
    };
    if check_labels(service, account).is_err() {
        return Some(INVALID);
    }
    let Some(line) = lines.next() else {
        return Some(PROMPT);
    };
    // Only an explicitly labelled value in the same message is eligible.
    // Do not trim or split the actual password, including spaces and punctuation.
    let value = ["密码：", "密码:", "password="]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix));
    let Some(value) =
        value.filter(|v| !v.is_empty() && v.len() <= 4096 && !v.contains(['\0', '\r']))
    else {
        return Some(INVALID);
    };
    if lines.next().is_some() {
        return Some(INVALID);
    }
    Some(match add(service, account, value.as_bytes()) {
        Outcome::Created => CREATED,
        Outcome::Exists => EXISTS,
        Outcome::Failed => FAILED,
    })
}

pub(crate) fn hook(prompt: &str, submit: bool) -> Option<(&'static str, bool)> {
    route(prompt, submit, |service, account, value| {
        #[cfg(target_os = "macos")]
        {
            mac::add(service, account, value)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (service, account, value);
            Outcome::Failed
        }
    })
    .map(|reply| (reply, reply != PROMPT && reply != PRIVATE))
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use security_framework::{
        item::{ItemClass, ItemSearchOptions},
        os::macos::keychain::SecKeychain,
    };
    use security_framework_sys::base::{errSecDuplicateItem, errSecItemNotFound};
    use std::process::{Command, Stdio};
    use zeroize::Zeroizing;

    fn name(service: &str) -> String {
        format!("Seedmem · {service}")
    }

    pub(super) fn exists(service: &str, account: &str) -> Result<bool> {
        let _quiet = SecKeychain::disable_user_interaction()?;
        exists_in(&SecKeychain::default()?, service, account)
    }

    pub(super) fn exists_in(keychain: &SecKeychain, service: &str, account: &str) -> Result<bool> {
        match ItemSearchOptions::new()
            .keychains(std::slice::from_ref(keychain))
            .class(ItemClass::generic_password())
            .service(&name(service))
            .account(account)
            .load_attributes(true)
            .load_data(false)
            .search()
        {
            Ok(items) => Ok(!items.is_empty()),
            Err(error) if error.code() == errSecItemNotFound => Ok(false),
            Err(_) => bail!("Cannot check local Keychain."),
        }
    }

    pub(super) fn add(service: &str, account: &str, value: &[u8]) -> Outcome {
        let Ok(_quiet) = SecKeychain::disable_user_interaction() else {
            return Outcome::Failed;
        };
        let Ok(store) = SecKeychain::default() else {
            return Outcome::Failed;
        };
        create(&store, service, account, value)
    }

    pub(super) fn create(
        store: &SecKeychain,
        service: &str,
        account: &str,
        value: &[u8],
    ) -> Outcome {
        match store.add_generic_password(&name(service), account, value) {
            Ok(()) => Outcome::Created,
            Err(e) if e.code() == errSecDuplicateItem => Outcome::Exists,
            Err(_) => Outcome::Failed,
        }
    }

    // Only validated non-secret labels cross argv. The answer goes directly
    // from the native dialog to a private child pipe, never to the CLI's stdout.
    const DIALOG: &str = r#"on run labels
    set entryPrompt to "服务  " & item 1 of labels & return & "账号  " & item 2 of labels & return & return & "密码只保存到这台 Mac 的钥匙串。"
    set response to display dialog entryPrompt with title "Seedmem · 保存密码" default answer "" with hidden answer buttons {"取消", "保存"} default button "保存" cancel button "取消" giving up after 120
    if gave up of response then error number -128
    return text returned of response
end run"#;

    pub(super) fn dialog(service: &str, account: &str) -> Result<()> {
        // CLI and stdio may be running in multiple agent processes.
        let dir = crate::client::home().join(".seedmem");
        std::fs::create_dir_all(&dir)?;
        let gate = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("password-dialog.lock"))?;
        if fs2::FileExt::try_lock_exclusive(&gate).is_err() {
            bail!("A local password dialog is already active. Do not retry.");
        }
        if exists(service, account)? {
            bail!(EXISTS);
        }
        let result = Command::new("/usr/bin/osascript")
            .args(["-e", DIALOG, "--", service, account])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        let mut value = Zeroizing::new(result.stdout);
        if !result.status.success()
            || value.pop() != Some(b'\n')
            || value.is_empty()
            || value.len() > 4096
            || value.contains(&0)
        {
            bail!("Password entry cancelled or invalid. Nothing saved.");
        }
        match add(service, account, &value) {
            Outcome::Created => Ok(()),
            Outcome::Exists => bail!(EXISTS),
            Outcome::Failed => bail!(FAILED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_deliberate_password_messages_create_items() {
        let no_write = |_: &str, _: &str, _: &[u8]| panic!("unexpected save");
        for input in [
            "保存密码 example.org demo@example.org",
            "记住密码 教学系统 老师1",
            "/seedmem-password example.org a+b",
        ] {
            assert_eq!(route(input, true, no_write), Some(PROMPT));
        }
        for input in [
            "保存密码",
            "保存密码 demo a b",
            "保存密码 demo $bad",
            "保存密码 a b\n密码：",
            "保存密码 demo a\n值",
            "保存密码 demo a\n密码：synthetic\nmore",
            "保存密码 demo a\u{202e}b\n密码：synthetic",
        ] {
            assert_eq!(route(input, true, no_write), Some(INVALID));
        }
        assert_eq!(route("怎么让 Seedmem 保存密码？", true, no_write), None);
        for input in [
            "密码：synthetic",
            "演示\n保存密码 demo a\n密码：synthetic",
            "> 保存密码 demo a\n密码：synthetic",
        ] {
            assert_eq!(route(input, true, no_write), Some(PRIVATE));
        }
        let input = "保存密码 demo 用户名\r\n密码：  synthetic=示例 🔒  \r\n";
        assert_eq!(route(input, false, no_write), Some(PRIVATE));
        assert_eq!(
            route(input, true, |service, account, value| {
                assert_eq!((service, account), ("demo", "用户名"));
                assert_eq!(value, "  synthetic=示例 🔒  ".as_bytes());
                Outcome::Created
            }),
            Some(CREATED)
        );
        assert_eq!(route(input, true, |_, _, _| Outcome::Exists), Some(EXISTS));
        assert_eq!(route(input, true, |_, _, _| Outcome::Failed), Some(FAILED));
    }

    #[tokio::test]
    async fn private_hooks_do_not_need_remote_credentials_or_disclose_input() {
        use crate::{
            client::Access,
            hook::{Format, output},
        };
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let access = Access {
            url: Some("invalid://never-opened".into()),
            db: dir.path().join("unused.db"),
            token_file: Some(dir.path().join("missing")),
            token: None,
            owner: "default".into(),
        };
        for (format, event) in [
            (Format::Claude, "UserPromptSubmit"),
            (Format::Codex, "UserPromptSubmit"),
            (Format::Antigravity, "PreInvocation"),
            (Format::Opencode, "chat.message"),
        ] {
            for (prompt, expected) in [
                ("保存密码 example.org demo", PROMPT),
                ("邮箱密码是synthetic", PRIVATE),
                ("保存密码 example.org demo\n密码：synthetic\nextra", INVALID),
            ] {
                let response = output(
                    format,
                    &access,
                    json!({"hook_event_name":event,"prompt":prompt}),
                )
                .await
                .unwrap();
                let text = response.to_string();
                assert!(!text.contains("synthetic") && !text.contains("example.org"));
                assert!(text.contains(expected));
                if expected == INVALID && matches!(format, Format::Claude | Format::Codex) {
                    assert_eq!(response["decision"], "block");
                }
            }
        }
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "creates and removes an isolated temporary macOS test keychain"]
    fn test_keychain_atomic_creation() {
        use security_framework::os::macos::keychain::{CreateOptions, SecKeychain};
        let _quiet = SecKeychain::disable_user_interaction().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("seedmem-test.keychain");
        let store = CreateOptions::new()
            .password(&uuid::Uuid::new_v4().to_string())
            .prompt_user(false)
            .create(&path)
            .unwrap();
        // Target only this randomly named temporary keychain, never the user's default.
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let result = std::process::Command::new("/usr/bin/security")
                    .arg("delete-keychain")
                    .arg(&self.0)
                    .output()
                    .unwrap();
                assert!(result.status.success());
            }
        }
        let _cleanup = Cleanup(path);
        assert!(!mac::exists_in(&store, "demo", "test").unwrap());
        let barrier = std::sync::Barrier::new(32);
        let results = std::thread::scope(|scope| {
            let store = &store;
            let gate = &barrier;
            let handles: Vec<_> = (0..32)
                .map(|i| {
                    scope.spawn(move || {
                        gate.wait();
                        let input = format!("保存密码 demo test\n密码：synthetic-{i}");
                        route(&input, true, |s, a, v| mac::create(store, s, a, v)).unwrap()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        let winner = results.iter().position(|&m| m == CREATED).unwrap();
        assert_eq!(results.iter().filter(|&&r| r == EXISTS).count(), 31);
        assert!(mac::exists_in(&store, "demo", "test").unwrap());
        assert!(!mac::exists_in(&store, "demo", "unrelated").unwrap());
        let (fake, _) = store
            .find_generic_password("Seedmem · demo", "test")
            .unwrap();
        assert_eq!(fake.as_ref(), format!("synthetic-{winner}").as_bytes());
        assert!(mac::create(&store, "demo", "other", b"synthetic") == Outcome::Created);
        assert!(mac::create(&store, "other", "test", b"synthetic") == Outcome::Created);
    }
}
