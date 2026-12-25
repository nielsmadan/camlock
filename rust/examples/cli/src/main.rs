use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use camlock::{
    CamlockError, Client, ClientOptions, CompleteOptions, CredentialSource, ErrorCode,
    KeyringStore, Message, ModelLevel, ModelPolicy, Provider, ProviderInfo, Schema, Settings, Task,
    configure_cli, providers,
};
#[cfg(test)]
use camlock::{CliPromptError, configure_cli_with};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use tempfile::NamedTempFile;

const CONNECTION_FIELD: &str = "ai_connection";
const MAX_JSON_DEPTH: usize = 1000;

const SUMMARY_PROMPT: &str =
    "Summarize in one sentence: A rain gauge recorded 12 mm overnight and 3 mm at noon.";
const LABEL_PROMPT: &str =
    "Classify this synthetic support ticket and give a reason: My invoice shows two charges.";

#[derive(Parser)]
#[command(about = "Try a Camlock connection and two synthetic tasks.")]
struct Cli {
    #[arg(long, value_name = "PATH", help = "App JSON config file")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, PartialEq, Eq, Subcommand)]
enum Command {
    #[command(about = "Choose and verify a connection")]
    Configure,
    #[command(about = "Show local connection status")]
    Status,
    #[command(about = "Verify the selected API key with the provider")]
    Test,
    #[command(about = "Run a synthetic task")]
    Complete {
        #[arg(value_enum)]
        task: CompleteTask,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CompleteTask {
    Summary,
    Label,
}

#[derive(Debug)]
enum ConfigError {
    ReadFailed,
    InvalidJson,
    NotObject,
    DuplicateKeys,
    ConnectionNotObject,
    ChangedDuringSetup,
    SaveFailed,
    Camlock(CamlockError),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadFailed => f.write_str("Could not read the app config file."),
            Self::InvalidJson => f.write_str("The app config file is invalid UTF-8 JSON."),
            Self::NotObject => f.write_str("The app config file must contain a JSON object."),
            Self::DuplicateKeys => {
                f.write_str("The app config file contains duplicate JSON fields.")
            }
            Self::ConnectionNotObject => {
                f.write_str("The AI connection settings must be a JSON object.")
            }
            Self::ChangedDuringSetup => {
                f.write_str("The app config file changed during setup. Run configure again.")
            }
            Self::SaveFailed => f.write_str("Could not save the app config file."),
            Self::Camlock(err) => err.fmt(f),
        }
    }
}

impl From<CamlockError> for ConfigError {
    fn from(value: CamlockError) -> Self {
        Self::Camlock(value)
    }
}

struct LoadedConfig {
    contents: String,
    has_fields: bool,
    closing_brace: usize,
    connection_span: Option<(usize, usize)>,
    previous: Option<Metadata>,
}

enum ScanFrame {
    Object {
        keys: HashSet<String>,
        expecting_first: bool,
    },
    Array {
        expecting_first: bool,
    },
}

struct JsonScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonScanner<'a> {
    const fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        Some(byte)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), ConfigError> {
        if self.next_byte() == Some(expected) {
            Ok(())
        } else {
            Err(ConfigError::InvalidJson)
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, ConfigError> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let byte = self.next_byte().ok_or(ConfigError::InvalidJson)?;
            let digit = match byte {
                b'0'..=b'9' => u16::from(byte - b'0'),
                b'a'..=b'f' => u16::from(byte - b'a' + 10),
                b'A'..=b'F' => u16::from(byte - b'A' + 10),
                _ => return Err(ConfigError::InvalidJson),
            };
            value = (value << 4) | digit;
        }
        Ok(value)
    }

    fn parse_string(&mut self) -> Result<String, ConfigError> {
        self.expect_byte(b'"')?;
        let mut out = Vec::new();
        loop {
            let byte = self.next_byte().ok_or(ConfigError::InvalidJson)?;
            match byte {
                b'"' => return String::from_utf8(out).map_err(|_| ConfigError::InvalidJson),
                0x00..=0x1F => return Err(ConfigError::InvalidJson),
                b'\\' => {
                    let esc = self.next_byte().ok_or(ConfigError::InvalidJson)?;
                    match esc {
                        b'"' | b'\\' | b'/' => out.push(esc),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0C),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&code) {
                                self.expect_byte(b'\\')?;
                                self.expect_byte(b'u')?;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(ConfigError::InvalidJson);
                                }
                                let combined = 0x1_0000
                                    + ((u32::from(code) - 0xD800) << 10)
                                    + (u32::from(low) - 0xDC00);
                                char::from_u32(combined).ok_or(ConfigError::InvalidJson)?
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return Err(ConfigError::InvalidJson);
                            } else {
                                char::from_u32(u32::from(code)).ok_or(ConfigError::InvalidJson)?
                            };
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        _ => return Err(ConfigError::InvalidJson),
                    }
                }
                other => out.push(other),
            }
        }
    }

    fn skip_literal(&mut self, literal: &[u8]) -> Result<(), ConfigError> {
        for &expected in literal {
            self.expect_byte(expected)?;
        }
        Ok(())
    }

    fn skip_number(&mut self) -> Result<(), ConfigError> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.next_byte() {
            Some(b'0') => {
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(ConfigError::InvalidJson);
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(ConfigError::InvalidJson),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.next_byte(), Some(b'0'..=b'9')) {
                return Err(ConfigError::InvalidJson);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.next_byte(), Some(b'0'..=b'9')) {
                return Err(ConfigError::InvalidJson);
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Ok(())
    }

    fn skip_value(&mut self, initial_depth: usize) -> Result<(), ConfigError> {
        let mut stack: Vec<ScanFrame> = Vec::new();
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'{') => {
                    if initial_depth + stack.len() >= MAX_JSON_DEPTH {
                        return Err(ConfigError::InvalidJson);
                    }
                    self.pos += 1;
                    stack.push(ScanFrame::Object {
                        keys: HashSet::new(),
                        expecting_first: true,
                    });
                }
                Some(b'[') => {
                    if initial_depth + stack.len() >= MAX_JSON_DEPTH {
                        return Err(ConfigError::InvalidJson);
                    }
                    self.pos += 1;
                    stack.push(ScanFrame::Array {
                        expecting_first: true,
                    });
                }
                Some(b'"') => {
                    let _ = self.parse_string()?;
                }
                Some(b't') => self.skip_literal(b"true")?,
                Some(b'f') => self.skip_literal(b"false")?,
                Some(b'n') => self.skip_literal(b"null")?,
                Some(b'-' | b'0'..=b'9') => self.skip_number()?,
                _ => return Err(ConfigError::InvalidJson),
            }
            if !advance_scan_stack(self, &mut stack)? {
                return Ok(());
            }
        }
    }
}

fn advance_scan_stack(
    scanner: &mut JsonScanner<'_>,
    stack: &mut Vec<ScanFrame>,
) -> Result<bool, ConfigError> {
    while let Some(top) = stack.last_mut() {
        scanner.skip_ws();
        match top {
            ScanFrame::Array { expecting_first } => {
                if *expecting_first && scanner.peek() == Some(b']') {
                    scanner.pos += 1;
                    stack.pop();
                    continue;
                }
                if !*expecting_first {
                    match scanner.peek() {
                        Some(b',') => scanner.pos += 1,
                        Some(b']') => {
                            scanner.pos += 1;
                            stack.pop();
                            continue;
                        }
                        _ => return Err(ConfigError::InvalidJson),
                    }
                }
                *expecting_first = false;
                return Ok(true);
            }
            ScanFrame::Object {
                keys,
                expecting_first,
            } => {
                if *expecting_first && scanner.peek() == Some(b'}') {
                    scanner.pos += 1;
                    stack.pop();
                    continue;
                }
                if !*expecting_first {
                    match scanner.peek() {
                        Some(b',') => scanner.pos += 1,
                        Some(b'}') => {
                            scanner.pos += 1;
                            stack.pop();
                            continue;
                        }
                        _ => return Err(ConfigError::InvalidJson),
                    }
                }
                *expecting_first = false;
                scanner.skip_ws();
                let key = scanner.parse_string()?;
                if !keys.insert(key) {
                    return Err(ConfigError::DuplicateKeys);
                }
                scanner.skip_ws();
                scanner.expect_byte(b':')?;
                return Ok(true);
            }
        }
    }
    Ok(false)
}

struct RootScan {
    has_fields: bool,
    closing_brace: usize,
    connection_span: Option<(usize, usize)>,
}

fn scan_root_object(contents: &str) -> Result<RootScan, ConfigError> {
    let mut scanner = JsonScanner::new(contents);
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        scanner.skip_value(0)?;
        scanner.skip_ws();
        if scanner.pos != scanner.bytes.len() {
            return Err(ConfigError::InvalidJson);
        }
        return Err(ConfigError::NotObject);
    }
    scanner.pos += 1;
    scanner.skip_ws();

    let mut keys = HashSet::new();
    let mut has_fields = false;
    let mut connection_span = None;
    let closing_brace;

    if scanner.peek() == Some(b'}') {
        closing_brace = scanner.pos;
        scanner.pos += 1;
    } else {
        loop {
            scanner.skip_ws();
            let key = scanner.parse_string()?;
            if !keys.insert(key.clone()) {
                return Err(ConfigError::DuplicateKeys);
            }
            scanner.skip_ws();
            scanner.expect_byte(b':')?;
            scanner.skip_ws();
            let start = scanner.pos;
            scanner.skip_value(1)?;
            let end = scanner.pos;
            if key == CONNECTION_FIELD {
                connection_span = Some((start, end));
            }
            has_fields = true;
            scanner.skip_ws();
            match scanner.next_byte() {
                Some(b',') => {}
                Some(b'}') => {
                    closing_brace = scanner.pos - 1;
                    break;
                }
                _ => return Err(ConfigError::InvalidJson),
            }
        }
    }

    scanner.skip_ws();
    if scanner.pos != scanner.bytes.len() {
        return Err(ConfigError::InvalidJson);
    }
    Ok(RootScan {
        has_fields,
        closing_brace,
        connection_span,
    })
}

fn resolve_config_path(path: &Path) -> Result<PathBuf, ConfigError> {
    if path.file_name().is_none() {
        return Err(ConfigError::ReadFailed);
    }
    match fs::canonicalize(path) {
        Ok(resolved) => Ok(resolved),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if fs::symlink_metadata(path).is_ok() {
                return Err(ConfigError::ReadFailed);
            }
            resolve_missing_path(path)
        }
        Err(_) => Err(ConfigError::ReadFailed),
    }
}

fn resolve_missing_path(path: &Path) -> Result<PathBuf, ConfigError> {
    use std::path::Component;

    let mut resolved = if path.is_absolute() {
        PathBuf::new()
    } else {
        fs::canonicalize(std::env::current_dir().map_err(|_| ConfigError::ReadFailed)?)
            .map_err(|_| ConfigError::ReadFailed)?
    };
    let mut missing_depth: usize = 0;

    for component in path.components() {
        match component {
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::RootDir => resolved.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
                missing_depth = missing_depth.saturating_sub(1);
            }
            Component::Normal(part) => {
                resolved.push(part);
                if missing_depth > 0 {
                    missing_depth += 1;
                } else {
                    match fs::canonicalize(&resolved) {
                        Ok(canon) => resolved = canon,
                        Err(err) if err.kind() == ErrorKind::NotFound => {
                            if fs::symlink_metadata(&resolved).is_ok() {
                                return Err(ConfigError::ReadFailed);
                            }
                            missing_depth = 1;
                        }
                        Err(_) => return Err(ConfigError::ReadFailed),
                    }
                }
            }
        }
    }

    Ok(resolved)
}

fn load_config(path: &Path) -> Result<LoadedConfig, ConfigError> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Ok(LoadedConfig {
                contents: "{}\n".to_owned(),
                has_fields: false,
                closing_brace: 1,
                connection_span: None,
                previous: None,
            });
        }
        Err(_) => return Err(ConfigError::ReadFailed),
    };
    let previous = file.metadata().map_err(|_| ConfigError::ReadFailed)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|_| ConfigError::ReadFailed)?;
    let contents = String::from_utf8(bytes).map_err(|_| ConfigError::InvalidJson)?;

    let scan = scan_root_object(&contents)?;
    Ok(LoadedConfig {
        contents,
        has_fields: scan.has_fields,
        closing_brace: scan.closing_brace,
        connection_span: scan.connection_span,
        previous: Some(previous),
    })
}

fn connection_settings(config: &LoadedConfig) -> Result<Option<Settings>, ConfigError> {
    let Some((start, end)) = config.connection_span else {
        return Ok(None);
    };
    let raw = config
        .contents
        .get(start..end)
        .ok_or(ConfigError::InvalidJson)?;
    if !raw.starts_with('{') {
        return Err(ConfigError::ConnectionNotObject);
    }
    Settings::from_json(raw)
        .map(Some)
        .map_err(ConfigError::from)
}

fn config_with_connection(config: &LoadedConfig, settings: Settings) -> String {
    let replacement = serde_json::to_string(&settings.to_mapping()).unwrap_or_default();
    if let Some((start, end)) = config.connection_span
        && let (Some(head), Some(tail)) = (config.contents.get(..start), config.contents.get(end..))
    {
        return format!("{head}{replacement}{tail}");
    }
    let head = config
        .contents
        .get(..config.closing_brace)
        .unwrap_or(&config.contents);
    let prefix = head.trim_end_matches([' ', '\t', '\r', '\n']);
    let tail = config.contents.get(config.closing_brace..).unwrap_or("}");
    let comma = if config.has_fields { "," } else { "" };
    format!("{prefix}{comma}\n  \"{CONNECTION_FIELD}\": {replacement}\n{tail}")
}

#[cfg(unix)]
type FileRevision = (u64, u64, i64, i64, i64, i64, u64);

#[cfg(not(unix))]
type FileRevision = (u64, Option<std::time::SystemTime>);

fn file_revision(metadata: Option<&Metadata>) -> Option<FileRevision> {
    let info = metadata?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((
            info.dev(),
            info.ino(),
            info.ctime(),
            info.ctime_nsec(),
            info.mtime(),
            info.mtime_nsec(),
            info.size(),
        ))
    }
    #[cfg(not(unix))]
    {
        Some((info.len(), info.modified().ok()))
    }
}

#[cfg(target_os = "macos")]
fn run_with_timeout(program: &str, args: &[&std::ffi::OsStr]) -> io::Result<()> {
    use std::process::{Command as ProcessCommand, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(10);
    const POLL_INTERVAL: Duration = Duration::from_millis(10);

    let mut child = ProcessCommand::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + SUBPROCESS_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!("{program} failed")))
            };
        }
        let now = Instant::now();
        if now >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{program} timed out"),
            ));
        }
        thread::sleep(deadline.saturating_duration_since(now).min(POLL_INTERVAL));
    }
}

fn check_config_revision(path: &Path, previous: Option<&Metadata>) -> Result<(), ConfigError> {
    let current = match fs::symlink_metadata(path) {
        Ok(meta) => Some(meta),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(_) => return Err(ConfigError::SaveFailed),
    };
    if let Some(meta) = &current
        && !meta.file_type().is_file()
    {
        return Err(ConfigError::ChangedDuringSetup);
    }
    if file_revision(current.as_ref()) != file_revision(previous) {
        return Err(ConfigError::ChangedDuringSetup);
    }
    Ok(())
}

fn preserve_access(path: &Path, temporary: &Path, previous: &Metadata) -> Result<(), ConfigError> {
    let writable = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|_| ConfigError::SaveFailed)?;
    let opened = writable.metadata().map_err(|_| ConfigError::SaveFailed)?;
    if !opened.file_type().is_file()
        || file_revision(Some(&opened)) != file_revision(Some(previous))
    {
        return Err(ConfigError::ChangedDuringSetup);
    }
    drop(writable);

    let copy = || -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            run_with_timeout(
                "/bin/cp",
                &[
                    std::ffi::OsStr::new("-p"),
                    path.as_os_str(),
                    temporary.as_os_str(),
                ],
            )?;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use std::os::unix::fs::MetadataExt;
            let owner = fs::metadata(temporary)?;
            if (owner.uid(), owner.gid()) != (previous.uid(), previous.gid()) {
                std::os::unix::fs::chown(temporary, Some(previous.uid()), Some(previous.gid()))?;
            }
            fs::set_permissions(temporary, previous.permissions())?;
        }
        #[cfg(not(unix))]
        {
            fs::set_permissions(temporary, previous.permissions())?;
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let access = fs::metadata(temporary)?;
            if (access.uid(), access.gid(), access.mode() & 0o7777)
                != (previous.uid(), previous.gid(), previous.mode() & 0o7777)
            {
                return Err(io::Error::other(
                    "Could not preserve config file permissions.",
                ));
            }
        }
        Ok(())
    };
    copy().map_err(|_| ConfigError::SaveFailed)
}

fn discard_config_copy(temp: NamedTempFile) {
    let temp_path = temp.into_temp_path();
    match fs::remove_file(&temp_path) {
        Ok(()) => {
            let _ = temp_path.keep();
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let _ = temp_path.keep();
        }
        #[cfg(target_os = "macos")]
        Err(err) if err.kind() == ErrorKind::PermissionDenied => {
            // A copied ACL can deny deletion of the temporary file.
            let _ = run_with_timeout(
                "/bin/chmod",
                &[std::ffi::OsStr::new("-N"), temp_path.as_os_str()],
            );
            if fs::remove_file(&temp_path).is_ok() {
                let _ = temp_path.keep();
            }
        }
        Err(_) => {}
    }
}

fn save_config_with<F, P>(
    path: &Path,
    contents: &str,
    previous: Option<&Metadata>,
    before_stat_check: F,
    persist_fn: P,
) -> Result<(), ConfigError>
where
    F: FnOnce(),
    P: FnOnce(NamedTempFile, &Path) -> Result<(), tempfile::PersistError>,
{
    check_config_revision(path, previous)?;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(parent).map_err(|_| ConfigError::SaveFailed)?;

    if let Some(prev) = previous
        && let Err(err) = preserve_access(path, temp.path(), prev)
    {
        discard_config_copy(temp);
        return Err(err);
    }

    let write_result = (|| -> io::Result<()> {
        let file = temp.as_file_mut();
        file.write_all(contents.as_bytes())?;
        file.flush()?;
        file.set_len(u64::try_from(contents.len()).map_err(io::Error::other)?)?;
        file.sync_all()?;
        Ok(())
    })();
    if write_result.is_err() {
        discard_config_copy(temp);
        return Err(ConfigError::SaveFailed);
    }

    before_stat_check();

    if let Err(err) = check_config_revision(path, previous) {
        discard_config_copy(temp);
        return Err(err);
    }

    if let Err(err) = persist_fn(temp, path) {
        discard_config_copy(err.file);
        return Err(ConfigError::SaveFailed);
    }
    Ok(())
}

fn provider_info(provider: Provider) -> Option<&'static ProviderInfo> {
    providers().iter().find(|info| info.provider == provider)
}

fn missing_key_message(settings: Settings) -> String {
    let env_var = provider_info(settings.provider)
        .map_or("the provider's API key variable", |info| info.env_var);
    match settings.credential_source {
        CredentialSource::Environment => {
            format!("Set {env_var} for the selected environment source.")
        }
        CredentialSource::AppKey => "Run configure to save a dedicated app key.".to_owned(),
        _ => format!("Set {env_var} or configure a dedicated app key."),
    }
}

fn terminal_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    let mut out = String::with_capacity(normalized.len());
    for ch in normalized.chars() {
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            out.push(ch);
        } else if ch == '\r' {
            out.push_str("\\r");
        } else {
            let _ = write!(&mut out, "\\x{:02x}", u32::from(ch));
        }
    }
    out
}

fn format_json_terminal_safe<T: serde::Serialize + ?Sized>(
    value: &T,
) -> Result<String, ConfigError> {
    let pretty = serde_json::to_string_pretty(value).map_err(|_| ConfigError::InvalidJson)?;
    let mut out = String::with_capacity(pretty.len());
    for ch in pretty.chars() {
        if ('\u{007f}'..='\u{009f}').contains(&ch) {
            let _ = write!(&mut out, "\\u{:04x}", u32::from(ch));
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn example_tasks() -> Result<Vec<Task>, CamlockError> {
    let mut label_models = BTreeMap::new();
    label_models.insert(Provider::OpenRouter, "openai/gpt-5.6-terra".to_owned());
    label_models.insert(Provider::Vercel, "openai/gpt-5.6-terra".to_owned());
    label_models.insert(Provider::Requesty, "openai/gpt-5.6-terra".to_owned());
    Ok(vec![
        Task::new("summary", ModelPolicy::Level(ModelLevel::Small))?,
        Task::new("label", ModelPolicy::Models(label_models))?,
    ])
}

fn label_schema() -> Schema {
    Schema::from_value(json!({
        "type": "object",
        "properties": {
            "label": {
                "type": "object",
                "properties": {
                    "category": {"type": "string", "enum": ["billing", "technical", "other"]},
                    "reason": {"type": "string"}
                },
                "required": ["category", "reason"],
                "additionalProperties": false
            }
        },
        "required": ["label"],
        "additionalProperties": false
    }))
}

fn run_command<F, P, O>(
    command: Command,
    config_path: &Path,
    client: &Client,
    settings: Option<Settings>,
    configure_fn: F,
    save_fn: P,
    out: &mut O,
) -> Result<u8, ConfigError>
where
    F: FnOnce(&Client) -> camlock::Result<Option<Settings>>,
    P: FnOnce(&Path, &str, Option<&Metadata>) -> Result<(), ConfigError>,
    O: Write,
{
    if command == Command::Configure {
        let Some(selected) = configure_fn(client)? else {
            let _ = writeln!(out, "Setup canceled.");
            return Ok(1);
        };
        let loaded = load_config(config_path)?;
        let current_settings = connection_settings(&loaded).ok().flatten();
        if current_settings != Some(selected) {
            let updated = config_with_connection(&loaded, selected);
            save_fn(config_path, &updated, loaded.previous.as_ref())?;
        }
        let label = provider_info(selected.provider).map_or("The provider", |info| info.label);
        let _ = writeln!(out, "{label} accepted the API key. Connection configured.");
        return Ok(0);
    }

    let Some(settings) = settings else {
        let _ = writeln!(
            out,
            "The AI connection is unconfigured. Run configure to choose a connection."
        );
        return Ok(u8::from(command != Command::Status));
    };

    match command {
        Command::Configure => Ok(0),
        Command::Status => {
            let status = client.status(Some(&settings))?;
            let _ = writeln!(out, "Provider {}", settings.provider);
            let _ = writeln!(out, "Credential source {}", settings.credential_source);
            if status.key_available {
                let _ = writeln!(out, "API key available.");
            } else {
                let _ = writeln!(out, "{}", missing_key_message(settings));
            }
            Ok(0)
        }
        Command::Test => {
            client.test_connection(&settings, None)?;
            let label = provider_info(settings.provider).map_or("The provider", |info| info.label);
            let _ = writeln!(out, "{label} accepted the API key.");
            Ok(0)
        }
        Command::Complete {
            task: CompleteTask::Summary,
        } => {
            let completion = client.complete(
                &settings,
                "summary",
                &[Message::user(SUMMARY_PROMPT)],
                CompleteOptions::default(),
            )?;
            let _ = writeln!(out, "{}", terminal_text(&completion.text));
            Ok(0)
        }
        Command::Complete {
            task: CompleteTask::Label,
        } => {
            let completion = client.complete(
                &settings,
                "label",
                &[Message::user(LABEL_PROMPT)],
                CompleteOptions {
                    schema: Some(label_schema()),
                    ..CompleteOptions::default()
                },
            )?;
            let formatted = format_json_terminal_safe(&completion.parsed)?;
            let _ = writeln!(out, "{formatted}");
            Ok(0)
        }
    }
}

fn format_camlock_error(
    error: &CamlockError,
    command: Command,
    settings: Option<Settings>,
) -> String {
    let mut message = format!("{} \u{2014} {error}", error.code());
    if command != Command::Configure
        && let Some(selected) = settings
    {
        if error.code() == ErrorCode::MissingKey {
            message = missing_key_message(selected);
        } else if error.code() == ErrorCode::MalformedKey {
            message.push(' ');
            message.push_str(&missing_key_message(selected));
        }
    }
    message
}

fn run_with<F, P, O, E>(
    cli: &Cli,
    client: &Client,
    configure_fn: F,
    save_fn: P,
    out: &mut O,
    err_out: &mut E,
) -> u8
where
    F: FnOnce(&Client) -> camlock::Result<Option<Settings>>,
    P: FnOnce(&Path, &str, Option<&Metadata>) -> Result<(), ConfigError>,
    O: Write,
    E: Write,
{
    let mut settings = None;
    let result = (|| -> Result<u8, ConfigError> {
        let resolved = resolve_config_path(&cli.config)?;
        let loaded = load_config(&resolved)?;
        if cli.command != Command::Configure {
            settings = connection_settings(&loaded)?;
        }
        run_command(
            cli.command,
            &resolved,
            client,
            settings,
            configure_fn,
            save_fn,
            out,
        )
    })();

    match result {
        Ok(code) => code,
        Err(ConfigError::Camlock(err)) => {
            let message = format_camlock_error(&err, cli.command, settings);
            let _ = writeln!(err_out, "{message}");
            1
        }
        Err(err) => {
            let _ = writeln!(err_out, "{err}");
            1
        }
    }
}

#[cfg(test)]
fn run_with_prompts<R, S, W, O, E>(
    cli: &Cli,
    client: &Client,
    read: R,
    read_secret: S,
    mut write_prompt: W,
    out: &mut O,
    err_out: &mut E,
) -> u8
where
    R: FnMut(&str) -> Result<String, CliPromptError>,
    S: FnMut(&str) -> Result<String, CliPromptError>,
    W: FnMut(&str),
    O: Write,
    E: Write,
{
    run_with(
        cli,
        client,
        |c| configure_cli_with(c, read, read_secret, &mut write_prompt),
        |path, contents, previous| {
            save_config_with(
                path,
                contents,
                previous,
                || {},
                |tmp, target| tmp.persist(target).map(|_| ()),
            )
        },
        out,
        err_out,
    )
}

fn run(cli: &Cli, client: &Client) -> u8 {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run_with(
        cli,
        client,
        configure_cli,
        |path, contents, previous| {
            save_config_with(
                path,
                contents,
                previous,
                || {},
                |tmp, target| tmp.persist(target).map(|_| ()),
            )
        },
        &mut stdout,
        &mut stderr,
    )
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let tasks = match example_tasks() {
        Ok(tasks) => tasks,
        Err(err) => {
            eprintln!("{} \u{2014} {err}", err.code());
            return ExitCode::from(1);
        }
    };
    let store = KeyringStore::new("camlock-example").ok();
    let client = match Client::with_options(
        tasks,
        ClientOptions {
            key_store: store.map(|s| Arc::new(s) as Arc<dyn camlock::KeyStore>),
            ..ClientOptions::default()
        },
    ) {
        Ok(client) => client,
        Err(err) => {
            eprintln!("{} \u{2014} {err}", err.code());
            return ExitCode::from(1);
        }
    };
    ExitCode::from(run(&cli, &client))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;
    use camlock::{
        HttpBody, HttpMethod, HttpRequest, HttpResponse, HttpTransport, InMemoryKeyStore, KeyStore,
    };
    use tempfile::TempDir;

    const ENV_NAME: &str = "OPENROUTER_API_KEY";
    const ENV_KEY: &str = "synthetic-environment-key";
    const APP_KEY: &str = "synthetic-new-app-key";
    const OLD_KEY: &str = "synthetic-old-app-key";

    struct ScriptedTransport {
        handler: Box<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>,
    }

    impl HttpTransport for ScriptedTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, camlock::TransportError> {
            Ok((self.handler)(request))
        }
    }

    fn accept_key() -> HttpResponse {
        HttpResponse {
            status_code: 200,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: HttpBody::Bytes(br#"{"data":{"is_management_key":false}}"#.to_vec()),
        }
    }

    fn reject_key(status: u16) -> HttpResponse {
        HttpResponse {
            status_code: status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: HttpBody::Bytes(br#"{"error":{"message":"rejected"}}"#.to_vec()),
        }
    }

    fn chat_response(model: &str, content: &str) -> HttpResponse {
        let body = json!({
            "model": model,
            "choices": [{
                "finish_reason": "stop",
                "message": {"content": content}
            }]
        });
        HttpResponse {
            status_code: 200,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: HttpBody::Bytes(serde_json::to_vec(&body).unwrap()),
        }
    }

    fn make_client_for_env(
        env_name: &'static str,
        env_key: Arc<Mutex<Option<String>>>,
        store: Option<Arc<dyn camlock::KeyStore>>,
        handler: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
    ) -> Client {
        Client::with_options(
            example_tasks().unwrap(),
            ClientOptions {
                key_store: store,
                environment: Some(Arc::new(move |name| {
                    if name == env_name {
                        env_key.lock().unwrap().clone()
                    } else {
                        None
                    }
                })),
                transport: Some(Arc::new(ScriptedTransport {
                    handler: Box::new(handler),
                })),
            },
        )
        .unwrap()
    }

    fn make_client(
        env_key: Arc<Mutex<Option<String>>>,
        store: Option<Arc<dyn camlock::KeyStore>>,
        handler: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
    ) -> Client {
        make_client_for_env(ENV_NAME, env_key, store, handler)
    }

    fn parse_cli(config: &Path, args: &[&str]) -> Cli {
        let mut full = vec!["camlock-example-cli", "--config", config.to_str().unwrap()];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap()
    }

    fn invoke(
        config: &Path,
        args: &[&str],
        client: &Client,
        answers: impl IntoIterator<Item = Result<&'static str, CliPromptError>>,
        secrets: impl IntoIterator<Item = Result<&'static str, CliPromptError>>,
    ) -> (u8, String, String, Vec<String>) {
        let cli = parse_cli(config, args);
        let mut answer_q: VecDeque<_> = answers.into_iter().collect();
        let mut secret_q: VecDeque<_> = secrets.into_iter().collect();
        let mut prompts = Vec::new();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_prompts(
            &cli,
            client,
            |_| answer_q.pop_front().unwrap().map(str::to_owned),
            |_| secret_q.pop_front().unwrap().map(str::to_owned),
            |line| prompts.push(line.to_owned()),
            &mut out,
            &mut err,
        );
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
            prompts,
        )
    }

    fn no_requests(_: &HttpRequest) -> HttpResponse {
        panic!("unexpected HTTP request");
    }

    #[test]
    fn full_lifecycle_status_configure_test_complete_and_errors() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("example.json");
        let host_config =
            json!({"ai": "codex", "ui": {"theme": "dark", "pinned": ["inbox", "archive"]}});
        fs::write(&config, serde_json::to_string(&host_config).unwrap()).unwrap();

        let env_key = Arc::new(Mutex::new(Some(ENV_KEY.to_owned())));
        let store = Arc::new(InMemoryKeyStore::with_keys([(
            Provider::OpenRouter,
            OLD_KEY.to_owned(),
        )]));
        let requests = Arc::new(Mutex::new(Vec::<(HttpMethod, String)>::new()));
        let req_log = Arc::clone(&requests);
        let env_expected = Arc::clone(&env_key);
        let label_payload = json!({"label": {"category": "billing", "reason": "Two charges"}});
        let replies = Arc::new(Mutex::new(VecDeque::from([
            "Synthetic\t summary\r\nLine \x1b[2J\u{009b}1A".to_owned(),
            serde_json::to_string(&label_payload).unwrap(),
        ])));
        let reply_q = Arc::clone(&replies);

        let client = make_client(Arc::clone(&env_key), Some(store.clone()), move |req| {
            let expected = env_expected.lock().unwrap().clone().unwrap();
            assert!(
                req.headers
                    .iter()
                    .any(|(k, v)| k == "Authorization" && v == &format!("Bearer {expected}"))
            );
            let path = req
                .url
                .strip_prefix("https://openrouter.ai")
                .unwrap_or(&req.url)
                .to_owned();
            req_log.lock().unwrap().push((req.method, path));
            if req.method == HttpMethod::Get {
                return accept_key();
            }
            let payload: serde_json::Value =
                serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
            if payload.get("response_format").is_none() {
                assert_eq!(payload["model"], "openai/gpt-5.6-luna");
            } else {
                assert_eq!(payload["model"], "openai/gpt-5.6-terra");
                let schema = &payload["response_format"]["json_schema"];
                assert_eq!(schema["strict"], true);
                assert_eq!(schema["schema"]["additionalProperties"], false);
            }
            let content = reply_q.lock().unwrap().pop_front().unwrap();
            chat_response(payload["model"].as_str().unwrap(), &content)
        });

        let (code, out, err, _) = invoke(&config, &["status"], &client, [], []);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("The AI connection is unconfigured."));

        let (code, out, err, prompts) = invoke(
            &config,
            &["configure"],
            &client,
            [Ok("openrouter"), Ok("yes")],
            [],
        );
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("OpenRouter accepted the API key. Connection configured."));
        assert!(prompts.iter().all(|p| !p.contains(ENV_KEY)));

        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(
            saved,
            json!({"ai": "codex", "ui": {"theme": "dark", "pinned": ["inbox", "archive"]}, "ai_connection": {"provider": "openrouter", "credential_source": "environment"}})
        );

        *env_key.lock().unwrap() = Some("synthetic-replacement-environment-key".to_owned());
        let (code, out, _, _) = invoke(&config, &["status"], &client, [], []);
        assert_eq!(code, 0);
        assert!(out.contains("Credential source environment\nAPI key available."));

        let (code, out, _, _) = invoke(&config, &["test"], &client, [], []);
        assert_eq!(code, 0);
        assert_eq!(out, "OpenRouter accepted the API key.\n");

        let (code, out, _, _) = invoke(&config, &["complete", "summary"], &client, [], []);
        assert_eq!(code, 0);
        assert_eq!(out, "Synthetic\t summary\nLine \\x1b[2J\\x9b1A\n");

        let (code, out, _, _) = invoke(&config, &["complete", "label"], &client, [], []);
        assert_eq!(code, 0);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&out).unwrap(),
            label_payload
        );

        *env_key.lock().unwrap() = None;
        let (code, out, _, _) = invoke(&config, &["status"], &client, [], []);
        assert_eq!(code, 0);
        assert!(out.contains("Set OPENROUTER_API_KEY"));

        assert_eq!(
            *requests.lock().unwrap(),
            vec![
                (HttpMethod::Get, "/api/v1/key".to_owned()),
                (HttpMethod::Get, "/api/v1/key".to_owned()),
                (HttpMethod::Post, "/api/v1/chat/completions".to_owned()),
                (HttpMethod::Post, "/api/v1/chat/completions".to_owned())
            ]
        );
        assert_eq!(
            store.get_key(Provider::OpenRouter).unwrap(),
            Some(OLD_KEY.to_owned())
        );
    }

    #[test]
    fn missing_and_malformed_env_key_errors_include_guidance() {
        for (provider, env_name) in [
            ("openrouter", "OPENROUTER_API_KEY"),
            ("vercel", "AI_GATEWAY_API_KEY"),
            ("requesty", "REQUESTY_API_KEY"),
        ] {
            let dir = TempDir::new().unwrap();
            let config = dir.path().join("example.json");
            fs::write(
                &config,
                format!(
                    r#"{{"ai_connection":{{"provider":"{provider}","credential_source":"environment"}}}}"#
                ),
            )
            .unwrap();

            let env_key = Arc::new(Mutex::new(None));
            let client = make_client_for_env(env_name, Arc::clone(&env_key), None, no_requests);
            let (code, _, err, _) = invoke(&config, &["test"], &client, [], []);
            assert_eq!(code, 1);
            assert!(err.contains(&format!("Set {env_name}")));

            *env_key.lock().unwrap() = Some(format!("{ENV_KEY} has whitespace"));
            let (code, _, err, _) = invoke(&config, &["test"], &client, [], []);
            assert_eq!(code, 1);
            assert!(err.contains("malformed_key"));
            assert!(err.contains(&format!("Set {env_name}")));
            assert!(!err.contains(ENV_KEY));
        }
    }

    #[test]
    fn vercel_configure_status_test_and_complete_use_provider_label_and_task_model() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("example.json");
        let label_payload = json!({"label": {"category": "billing", "reason": "Two charges"}});
        let label_json = serde_json::to_string(&label_payload).unwrap();
        let requests = Arc::new(Mutex::new(Vec::<(HttpMethod, String)>::new()));
        let req_log = Arc::clone(&requests);

        let client = make_client_for_env(
            "AI_GATEWAY_API_KEY",
            Arc::new(Mutex::new(Some(ENV_KEY.to_owned()))),
            None,
            move |req| {
                let path = req
                    .url
                    .strip_prefix("https://ai-gateway.vercel.sh")
                    .unwrap_or(&req.url)
                    .to_owned();
                req_log.lock().unwrap().push((req.method, path));
                if req.method == HttpMethod::Get {
                    return HttpResponse {
                        status_code: 200,
                        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                        body: HttpBody::Bytes(
                            br#"{"balance":"12.50","total_used":"1.25"}"#.to_vec(),
                        ),
                    };
                }
                let payload: serde_json::Value =
                    serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
                assert_eq!(payload["model"], "openai/gpt-5.6-terra");
                chat_response("openai/gpt-5.6-terra", &label_json)
            },
        );

        let (code, out, err, _) = invoke(
            &config,
            &["configure"],
            &client,
            [Ok("vercel"), Ok("yes")],
            [],
        );
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("Vercel AI Gateway accepted the API key. Connection configured."));

        let (code, out, err, _) = invoke(&config, &["status"], &client, [], []);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("Provider vercel\n"));
        assert!(out.contains("API key available."));

        let (code, out, err, _) = invoke(&config, &["test"], &client, [], []);
        assert_eq!(code, 0, "{err}");
        assert_eq!(out, "Vercel AI Gateway accepted the API key.\n");

        let (code, out, err, _) = invoke(&config, &["complete", "label"], &client, [], []);
        assert_eq!(code, 0, "{err}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&out).unwrap(),
            label_payload
        );
        assert_eq!(
            *requests.lock().unwrap(),
            vec![
                (HttpMethod::Get, "/v1/credits".to_owned()),
                (HttpMethod::Get, "/v1/credits".to_owned()),
                (HttpMethod::Post, "/v1/chat/completions".to_owned()),
            ]
        );
    }

    #[test]
    fn requesty_configure_status_test_and_complete_use_provider_label_and_task_model() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("example.json");
        let label_payload = json!({"label": {"category": "billing", "reason": "Two charges"}});
        let label_json = serde_json::to_string(&label_payload).unwrap();
        let requests = Arc::new(Mutex::new(Vec::<(HttpMethod, String)>::new()));
        let req_log = Arc::clone(&requests);

        let client = make_client_for_env(
            "REQUESTY_API_KEY",
            Arc::new(Mutex::new(Some(ENV_KEY.to_owned()))),
            None,
            move |req| {
                let path = req
                    .url
                    .strip_prefix("https://router.requesty.ai")
                    .unwrap_or(&req.url)
                    .to_owned();
                req_log.lock().unwrap().push((req.method, path));
                if req.method == HttpMethod::Get {
                    return HttpResponse {
                        status_code: 200,
                        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                        body: HttpBody::Bytes(br#"{"data":[]}"#.to_vec()),
                    };
                }
                let payload: serde_json::Value =
                    serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
                assert_eq!(payload["model"], "openai/gpt-5.6-terra");
                chat_response("openai/gpt-5.6-terra", &label_json)
            },
        );

        let (code, out, err, _) = invoke(
            &config,
            &["configure"],
            &client,
            [Ok("requesty"), Ok("yes")],
            [],
        );
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("Requesty accepted the API key. Connection configured."));

        let (code, out, err, _) = invoke(&config, &["status"], &client, [], []);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("Provider requesty\n"));
        assert!(out.contains("API key available."));

        let (code, out, err, _) = invoke(&config, &["test"], &client, [], []);
        assert_eq!(code, 0, "{err}");
        assert_eq!(out, "Requesty accepted the API key.\n");

        let (code, out, err, _) = invoke(&config, &["complete", "label"], &client, [], []);
        assert_eq!(code, 0, "{err}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&out).unwrap(),
            label_payload
        );
        assert_eq!(
            *requests.lock().unwrap(),
            vec![
                (HttpMethod::Get, "/v1/models".to_owned()),
                (HttpMethod::Get, "/v1/models".to_owned()),
                (HttpMethod::Post, "/v1/chat/completions".to_owned()),
            ]
        );
    }

    #[test]
    fn missing_and_malformed_app_key_errors_include_guidance() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("example.json");
        fs::write(
            &config,
            r#"{"ai_connection":{"provider":"openrouter","credential_source":"app_key"}}"#,
        )
        .unwrap();

        let store = Arc::new(InMemoryKeyStore::new());
        let client = make_client(Arc::new(Mutex::new(None)), Some(store.clone()), no_requests);
        let (code, out, _, _) = invoke(&config, &["status"], &client, [], []);
        assert_eq!(code, 0);
        assert!(out.contains("Run configure to save a dedicated app key."));

        let (code, _, err, _) = invoke(&config, &["test"], &client, [], []);
        assert_eq!(code, 1);
        assert!(err.contains("Run configure to save a dedicated app key."));

        store
            .set_key(Provider::OpenRouter, &format!("{APP_KEY} has whitespace"))
            .unwrap();
        let (code, _, err, _) = invoke(&config, &["test"], &client, [], []);
        assert_eq!(code, 1);
        assert!(err.contains("malformed_key"));
        assert!(err.contains("Run configure to save a dedicated app key."));
        assert!(!err.contains(APP_KEY));
    }

    #[test]
    fn complete_label_escapes_del_and_c1_control_characters() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("example.json");
        fs::write(
            &config,
            r#"{"ai_connection":{"provider":"openrouter","credential_source":"environment"}}"#,
        )
        .unwrap();

        let payload = json!({
            "label": {
                "category": "billing",
                "reason": "Two charges \u{001b}[2J\u{007f}\u{009b}1A\u{009d}0;title\u{0007}"
            }
        });
        let payload_json = serde_json::to_string(&payload).unwrap();
        let client = make_client(
            Arc::new(Mutex::new(Some(ENV_KEY.to_owned()))),
            None,
            move |req| {
                let body: serde_json::Value =
                    serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
                chat_response(body["model"].as_str().unwrap(), &payload_json)
            },
        );
        let (code, out, err, _) = invoke(&config, &["complete", "label"], &client, [], []);
        assert_eq!(code, 0, "{err}");
        assert!(out.chars().all(|ch| ch == '\n'
            || !('\u{0000}'..='\u{001f}').contains(&ch)
                && !('\u{007f}'..='\u{009f}').contains(&ch)));
        assert!(out.contains("\\u007f"));
        assert!(out.contains("\\u009b"));
        assert!(out.contains("\\u009d"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&out).unwrap(),
            payload
        );
    }

    #[test]
    fn missing_parent_directory_is_unconfigured_for_status_and_save_error_for_configure() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("no/such/dir/app.json");
        let client = make_client(Arc::new(Mutex::new(Some(ENV_KEY.to_owned()))), None, |_| {
            accept_key()
        });
        let (code, out, err, _) = invoke(&config, &["status"], &client, [], []);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("The AI connection is unconfigured."));

        let (code, _, err, _) = invoke(
            &config,
            &["configure"],
            &client,
            [Ok("openrouter"), Ok("yes")],
            [],
        );
        assert_eq!(code, 1);
        assert!(err.contains("Could not save the app config file."));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn retains_config_acl_on_macos() {
        struct AclCleanup<'a>(&'a Path);
        impl Drop for AclCleanup<'_> {
            fn drop(&mut self) {
                if let Ok(entries) = fs::read_dir(self.0) {
                    for entry in entries.flatten() {
                        let _ = std::process::Command::new("/bin/chmod")
                            .arg("-N")
                            .arg(entry.path())
                            .status();
                    }
                }
            }
        }

        let host_config =
            json!({"ai": "codex", "ui": {"theme": "dark", "pinned": ["inbox", "archive"]}});
        for (right, expected_code) in [("execute", 0u8), ("write", 1u8), ("delete", 1u8)] {
            let dir = TempDir::new().unwrap();
            let _cleanup = AclCleanup(dir.path());
            let config = dir.path().join("app.json");
            fs::write(&config, serde_json::to_string(&host_config).unwrap()).unwrap();
            let rule = format!("everyone deny {right}");
            let status = std::process::Command::new("/bin/chmod")
                .args(["+a", &rule])
                .arg(&config)
                .status()
                .unwrap();
            assert!(status.success());

            let client = make_client(Arc::new(Mutex::new(Some(ENV_KEY.to_owned()))), None, |_| {
                accept_key()
            });
            let (code, _, _, _) = invoke(
                &config,
                &["configure"],
                &client,
                [Ok("openrouter"), Ok("yes")],
                [],
            );
            assert_eq!(code, expected_code);

            let acl = std::process::Command::new("/bin/ls")
                .args(["-le"])
                .arg(&config)
                .output()
                .unwrap();
            assert!(acl.status.success());
            let acl_text = String::from_utf8(acl.stdout).unwrap();
            assert!(acl_text.contains(&rule));

            let expected = if expected_code == 0 {
                json!({
                    "ai": "codex",
                    "ui": {"theme": "dark", "pinned": ["inbox", "archive"]},
                    "ai_connection": {"provider": "openrouter", "credential_source": "environment"}
                })
            } else {
                host_config.clone()
            };
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&config).unwrap())
                    .unwrap(),
                expected
            );
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn preserves_host_formatting_exact_numbers_and_replaces_escaped_or_null_connection() {
        for existing_connection in [false, true] {
            let dir = TempDir::new().unwrap();
            let config = dir.path().join("app.json");
            let fields = r#"{"ui": {"ai_connection": "keep }"}, "numbers": [0.123456789012345678901, 1e400, 1e-1000]"#;
            let suffix = if existing_connection {
                r#", "\u0061i_connection": null"#
            } else {
                ""
            };
            fs::write(&config, format!("{fields}{suffix}}}\n")).unwrap();

            let env_key = Arc::new(Mutex::new(Some(ENV_KEY.to_owned())));
            let client = make_client(env_key, None, |_| accept_key());
            let (code, _, err, _) = invoke(
                &config,
                &["configure"],
                &client,
                [Ok("openrouter"), Ok("yes")],
                [],
            );
            assert_eq!(code, 0, "{err}");
            let updated = fs::read_to_string(&config).unwrap();
            assert!(updated.contains(r#""ui": {"ai_connection": "keep }"}"#));
            assert!(updated.contains("[0.123456789012345678901, 1e400, 1e-1000]"));
            assert!(updated.contains(r#""credential_source":"environment""#));
            assert!(updated.contains(r#""provider":"openrouter""#));
        }
    }

    #[test]
    fn canceled_configure_keeps_existing_config_and_app_key_rotation_checks_failures() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("example.json");
        let original = serde_json::to_string_pretty(&json!({
            "ai": "codex",
            "ai_connection": {"provider": "openrouter", "credential_source": "app_key"}
        }))
        .unwrap();
        fs::write(&config, &original).unwrap();

        let env_key = Arc::new(Mutex::new(Some(ENV_KEY.to_owned())));
        let store = Arc::new(InMemoryKeyStore::with_keys([(
            Provider::OpenRouter,
            OLD_KEY.to_owned(),
        )]));

        let client_no_req = make_client(Arc::clone(&env_key), Some(store.clone()), no_requests);
        let (code, out, _, _) = invoke(&config, &["configure"], &client_no_req, [Ok("")], []);
        assert_eq!(code, 1);
        assert!(out.contains("Setup canceled."));
        assert_eq!(fs::read_to_string(&config).unwrap(), original);

        let client_reject = make_client(Arc::clone(&env_key), Some(store.clone()), |_| {
            reject_key(401)
        });
        let (code, _, err, _) = invoke(
            &config,
            &["configure"],
            &client_reject,
            [Ok("openrouter"), Ok("no"), Ok("yes")],
            [Ok(APP_KEY)],
        );
        assert_eq!(code, 1);
        assert!(err.contains("key_rejected"));
        assert!(!err.contains(APP_KEY));
        assert_eq!(
            store.get_key(Provider::OpenRouter).unwrap(),
            Some(OLD_KEY.to_owned())
        );

        let client_accept = make_client(env_key, Some(store.clone()), |_| accept_key());
        let (code, out, err, _) = invoke(
            &config,
            &["configure"],
            &client_accept,
            [Ok("openrouter"), Ok("no"), Ok("yes")],
            [Ok(APP_KEY)],
        );
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("Connection configured."));
        assert_eq!(
            store.get_key(Provider::OpenRouter).unwrap(),
            Some(APP_KEY.to_owned())
        );
    }

    #[test]
    fn failed_persist_keeps_existing_settings_and_cleans_up_temp() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("example.json");
        let original = serde_json::to_string(&json!({
            "ai": "codex",
            "ai_connection": {"provider": "openrouter", "credential_source": "environment"}
        }))
        .unwrap();
        fs::write(&config, &original).unwrap();

        let env_key = Arc::new(Mutex::new(Some(ENV_KEY.to_owned())));
        let store = Arc::new(InMemoryKeyStore::with_keys([(
            Provider::OpenRouter,
            OLD_KEY.to_owned(),
        )]));
        let client = make_client(env_key, Some(store), |_| accept_key());
        let cli = parse_cli(&config, &["configure"]);
        let mut answers = VecDeque::from(["openrouter", "no", "yes"]);
        let mut secrets = VecDeque::from([APP_KEY]);
        let mut out = Vec::new();
        let mut err = Vec::new();

        let code = run_with(
            &cli,
            &client,
            |c| {
                configure_cli_with(
                    c,
                    |_| Ok(answers.pop_front().unwrap().to_owned()),
                    |_| Ok(secrets.pop_front().unwrap().to_owned()),
                    |_| {},
                )
            },
            |path, contents, prev| {
                save_config_with(
                    path,
                    contents,
                    prev,
                    || {},
                    |tmp, _target| {
                        Err(tempfile::PersistError {
                            error: io::Error::other("synthetic persist failure"),
                            file: tmp,
                        })
                    },
                )
            },
            &mut out,
            &mut err,
        );

        assert_eq!(code, 1);
        assert!(
            String::from_utf8(err)
                .unwrap()
                .contains("Could not save the app config file.")
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), original);
        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn detects_concurrent_config_modification_before_persist() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("app.json");
        fs::write(&config, r#"{"ai": "codex"}"#).unwrap();
        let concurrent = r#"{"ai": "codex", "host_writer": "light theme"}"#;

        let env_key = Arc::new(Mutex::new(Some(ENV_KEY.to_owned())));
        let client = make_client(env_key, None, |_| accept_key());
        let cli = parse_cli(&config, &["configure"]);
        let mut answers = VecDeque::from(["openrouter", "yes"]);
        let mut out = Vec::new();
        let mut err = Vec::new();

        let code = run_with(
            &cli,
            &client,
            |c| {
                configure_cli_with(
                    c,
                    |_| Ok(answers.pop_front().unwrap().to_owned()),
                    |_| panic!("unexpected secret"),
                    |_| {},
                )
            },
            |path, contents, prev| {
                save_config_with(
                    path,
                    contents,
                    prev,
                    || fs::write(path, concurrent).unwrap(),
                    |tmp, target| tmp.persist(target).map(|_| ()),
                )
            },
            &mut out,
            &mut err,
        );

        assert_eq!(code, 1);
        assert!(
            String::from_utf8(err)
                .unwrap()
                .contains("The app config file changed during setup.")
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), concurrent);
        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_replacement_before_preserve_access() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new().unwrap();
        let config = dir.path().join("app.json");
        let target = dir.path().join("other.json");
        fs::write(&config, r#"{"ai": "codex"}"#).unwrap();
        fs::write(&target, r#"{"secret": "untouched"}"#).unwrap();
        let loaded = load_config(&config).unwrap();

        fs::remove_file(&config).unwrap();
        symlink(&target, &config).unwrap();

        let err = save_config_with(
            &config,
            r#"{"ai": "changed"}"#,
            loaded.previous.as_ref(),
            || {},
            |tmp, path| tmp.persist(path).map(|_| ()),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::ChangedDuringSetup));
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            r#"{"secret": "untouched"}"#
        );
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, vec!["app.json", "other.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn switches_sources_through_symlink_and_preserves_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = TempDir::new().unwrap();
        let config = dir.path().join("example.json");
        fs::write(
            &config,
            serde_json::to_string(&json!({
                "ai": "codex",
                "ai_connection": {"provider": "openrouter", "credential_source": "app_key"}
            }))
            .unwrap(),
        )
        .unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o640)).unwrap();

        let linked = dir.path().join("linked.json");
        symlink("example.json", &linked).unwrap();

        let env_key = Arc::new(Mutex::new(Some(ENV_KEY.to_owned())));
        let client = make_client(env_key, None, |_| accept_key());
        let (code, _, err, _) = invoke(
            &linked,
            &["configure"],
            &client,
            [Ok("openrouter"), Ok("yes")],
            [],
        );
        assert_eq!(code, 0, "{err}");
        assert_eq!(fs::read_link(&linked).unwrap(), Path::new("example.json"));
        assert_eq!(
            fs::metadata(&config).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(
            parsed["ai_connection"],
            json!({"provider": "openrouter", "credential_source": "environment"})
        );
    }

    #[test]
    fn rejects_unreadable_and_invalid_configs() {
        let deep_brackets = format!(
            "{}{}{}}}",
            r#"{"ai_connection":"#,
            "[".repeat(10_000),
            "]".repeat(10_000)
        );
        let cases: &[(&[u8], &str)] = &[
            (b"\xff", "The app config file is invalid UTF-8 JSON."),
            (b"{\"ai_connection\":", "The app config file is invalid UTF-8 JSON."),
            (b"{\"theme\": NaN}", "The app config file is invalid UTF-8 JSON."),
            (deep_brackets.as_bytes(), "The app config file is invalid UTF-8 JSON."),
            (b"", "The app config file is invalid UTF-8 JSON."),
            (b"[]", "The app config file must contain a JSON object."),
            (
                br#"{"ai_connection":{"provider":"openrouter","credential_source":"app_key","credential_source":"environment"}}"#,
                "The app config file contains duplicate JSON fields.",
            ),
            (
                br#"{"ui":{"theme":"dark","theme":"light"}}"#,
                "The app config file contains duplicate JSON fields.",
            ),
            (
                br#"{"a":1,"\u0061":2}"#,
                "The app config file contains duplicate JSON fields.",
            ),
            (
                br#"{"ai_connection": null}"#,
                "The AI connection settings must be a JSON object.",
            ),
            (
                br#"{"ai_connection": {"provider": "openrouter"}}"#,
                "invalid_settings",
            ),
        ];

        let env_key = Arc::new(Mutex::new(None));
        let client = make_client(env_key, None, no_requests);

        for (bytes, expected) in cases {
            let dir = TempDir::new().unwrap();
            let config = dir.path().join("example.json");
            fs::write(&config, bytes).unwrap();
            let (code, _, err, _) = invoke(&config, &["status"], &client, [], []);
            assert_eq!(code, 1, "expected failure for {expected}");
            assert!(err.contains(expected), "got `{err}`, expected `{expected}`");
        }

        let dir = TempDir::new().unwrap();
        let dir_as_config = dir.path().join("dir_config");
        fs::create_dir(&dir_as_config).unwrap();
        let (code, _, err, _) = invoke(&dir_as_config, &["status"], &client, [], []);
        assert_eq!(code, 1);
        assert!(err.contains("Could not read the app config file."));
    }

    #[test]
    fn creates_missing_config_rereads_during_rotation_and_rejects_unconfigured_commands() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("new-config.json");
        let env_key = Arc::new(Mutex::new(Some(ENV_KEY.to_owned())));
        let client_no_req = make_client(Arc::clone(&env_key), None, no_requests);
        let (code, out, _, _) = invoke(&config, &["test"], &client_no_req, [], []);
        assert_eq!(code, 1);
        assert!(out.contains("The AI connection is unconfigured."));

        let client_env = make_client(env_key, None, |_| accept_key());
        let (code, _, err, _) = invoke(
            &config,
            &["configure"],
            &client_env,
            [Ok("openrouter"), Ok("yes")],
            [],
        );
        assert_eq!(code, 0, "{err}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&config).unwrap())
                .unwrap(),
            json!({"ai_connection": {"provider": "openrouter", "credential_source": "environment"}})
        );

        let store = Arc::new(InMemoryKeyStore::new());
        let config_path_clone = config.clone();
        let client_rotate = make_client(
            Arc::new(Mutex::new(None)),
            Some(store.clone()),
            move |_| {
                fs::write(
                &config_path_clone,
                r#"{"ui":{"theme":"light"},"ai_connection":{"provider":"openrouter","credential_source":"environment"}}"#,
            )
            .unwrap();
                accept_key()
            },
        );
        let (code, _, err, _) = invoke(
            &config,
            &["configure"],
            &client_rotate,
            [Ok("openrouter"), Ok("yes")],
            [Ok(APP_KEY)],
        );
        assert_eq!(code, 0, "{err}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&config).unwrap())
                .unwrap(),
            json!({"ui": {"theme": "light"}, "ai_connection": {"provider": "openrouter", "credential_source": "app_key"}})
        );
        assert_eq!(
            store.get_key(Provider::OpenRouter).unwrap(),
            Some(APP_KEY.to_owned())
        );
    }
}
