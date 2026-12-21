use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::sync::{Mutex, PoisonError};

use crate::client::Client;
use crate::contracts::{CredentialSource, Settings, providers};
use crate::error::Result;
use crate::internal::{is_blank, strip_unicode_whitespace};

static SECRET_PROMPT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliPromptError {
    Eof,
    Interrupted,
    HiddenInputUnavailable,
    Io,
}

impl fmt::Display for CliPromptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eof => f.write_str("end of input"),
            Self::Interrupted => f.write_str("input interrupted"),
            Self::HiddenInputUnavailable => f.write_str("hidden terminal input unavailable"),
            Self::Io => f.write_str("terminal I/O failed"),
        }
    }
}

impl std::error::Error for CliPromptError {}

pub fn configure_cli(client: &Client) -> Result<Option<Settings>> {
    configure_cli_with(client, read_line_stdin, read_secret_terminal, write_stdout)
}

pub fn configure_cli_with<R, S, W>(
    client: &Client,
    mut read: R,
    mut read_secret: S,
    mut write: W,
) -> Result<Option<Settings>>
where
    R: FnMut(&str) -> std::result::Result<String, CliPromptError>,
    S: FnMut(&str) -> std::result::Result<String, CliPromptError>,
    W: FnMut(&str),
{
    let options = providers();
    for option in options {
        write(&format!("{} ({})", option.label, option.provider));
        write(option.instructions);
        write(option.api_key_url);
    }

    let Some(raw_provider) = prompt_line(&mut read, "Provider ID (Enter to cancel): ", &mut write)
    else {
        return Ok(None);
    };
    let selected = strip_unicode_whitespace(&raw_provider).to_lowercase();
    if selected.is_empty() {
        return Ok(None);
    }
    let Some(provider) = options
        .iter()
        .find(|option| option.provider.as_str() == selected)
    else {
        write("Choose one of the listed provider IDs.");
        return Ok(None);
    };

    let environment = Settings::new(provider.provider, CredentialSource::Environment);
    if client.status(Some(&environment))?.key_available {
        let question = format!("Use {} and test the connection? [y/n] ", provider.env_var);
        let Some(raw_answer) = prompt_line(&mut read, &question, &mut write) else {
            return Ok(None);
        };
        let answer = strip_unicode_whitespace(&raw_answer).to_lowercase();
        if answer == "y" || answer == "yes" {
            return client.configure(&environment, None).map(Some);
        }
        if answer != "n" && answer != "no" {
            return Ok(None);
        }
    } else {
        write(&format!("{} is missing or empty.", provider.env_var));
    }

    if !client.can_save_keys() {
        write("Dedicated app keys require an application credential store.");
        return Ok(None);
    }

    let Some(raw_answer) = prompt_line(
        &mut read,
        "Enter and test a dedicated app key? [y/N] ",
        &mut write,
    ) else {
        return Ok(None);
    };
    let answer = strip_unicode_whitespace(&raw_answer).to_lowercase();
    if answer != "y" && answer != "yes" {
        return Ok(None);
    }

    let Some(key) = prompt_line(
        &mut read_secret,
        "Dedicated app key (Enter to cancel): ",
        &mut write,
    ) else {
        return Ok(None);
    };
    if is_blank(&key) {
        return Ok(None);
    }
    client
        .configure(
            &Settings::new(provider.provider, CredentialSource::AppKey),
            Some(&key),
        )
        .map(Some)
}

fn prompt_line<F, W>(read: &mut F, prompt: &str, write: &mut W) -> Option<String>
where
    F: FnMut(&str) -> std::result::Result<String, CliPromptError>,
    W: FnMut(&str),
{
    match read(prompt) {
        Ok(value) => Some(value),
        Err(CliPromptError::Eof | CliPromptError::Interrupted | CliPromptError::Io) => None,
        Err(CliPromptError::HiddenInputUnavailable) => {
            write("This terminal cannot hide key input.");
            None
        }
    }
}

fn write_stdout(line: &str) {
    let _ = writeln!(io::stdout(), "{line}");
}

fn read_line_stdin(prompt: &str) -> std::result::Result<String, CliPromptError> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(prompt.as_bytes())
        .map_err(|_| CliPromptError::Io)?;
    stdout.flush().map_err(|_| CliPromptError::Io)?;
    drop(stdout);

    let mut line = String::new();
    let mut stdin = io::stdin().lock();
    let count = stdin.read_line(&mut line).map_err(|err| {
        if err.kind() == io::ErrorKind::Interrupted {
            CliPromptError::Interrupted
        } else {
            CliPromptError::Io
        }
    })?;
    drop(stdin);
    if count == 0 {
        return Err(CliPromptError::Eof);
    }
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    Ok(line)
}

fn read_secret_terminal(prompt: &str) -> std::result::Result<String, CliPromptError> {
    let _guard = SECRET_PROMPT_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    #[cfg(unix)]
    {
        unix::read_secret(prompt)
    }
    #[cfg(not(unix))]
    {
        let _ = prompt;
        Err(CliPromptError::HiddenInputUnavailable)
    }
}

fn read_secret_bytes(reader: &mut dyn Read) -> std::result::Result<String, CliPromptError> {
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => return Err(CliPromptError::Eof),
            Ok(_) => match byte {
                [b'\r' | b'\n'] => break,
                [0x03] => return Err(CliPromptError::Interrupted),
                [0x04] => return Err(CliPromptError::Eof),
                [0x7f | 0x08] => pop_utf8_char(&mut bytes),
                [other] => bytes.push(other),
            },
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err(CliPromptError::Io),
        }
    }
    String::from_utf8(bytes).map_err(|_| CliPromptError::Io)
}

fn pop_utf8_char(bytes: &mut Vec<u8>) {
    while let Some(last) = bytes.pop() {
        if (last & 0b1100_0000) != 0b1000_0000 {
            break;
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::fd::{AsFd, OwnedFd};

    use rustix::fs::{Mode, OFlags, open};
    use rustix::termios::{
        LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr, tcsetattr,
    };

    use super::{CliPromptError, read_secret_bytes};

    struct TermiosGuard<'a, W: Write> {
        fd: OwnedFd,
        original: Termios,
        output: &'a mut W,
        write_newline: bool,
    }

    impl<W: Write> Drop for TermiosGuard<'_, W> {
        fn drop(&mut self) {
            let _ = tcsetattr(&self.fd, OptionalActions::Flush, &self.original);
            if self.write_newline {
                let _ = self.output.write_all(b"\n");
                let _ = self.output.flush();
            }
        }
    }

    pub(super) fn read_secret(prompt: &str) -> std::result::Result<String, CliPromptError> {
        if let Ok(fd) = open(
            "/dev/tty",
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            let file = File::from(fd);
            let mut reader = &file;
            let mut writer = &file;
            return read_secret_with_streams(prompt, &mut reader, &mut writer);
        }
        let mut stdin = io::stdin().lock();
        let mut stderr = io::stderr().lock();
        read_secret_with_streams(prompt, &mut stdin, &mut stderr)
    }

    pub(super) fn read_secret_with_streams<R, W>(
        prompt: &str,
        reader: &mut R,
        output: &mut W,
    ) -> std::result::Result<String, CliPromptError>
    where
        R: Read + AsFd,
        W: Write,
    {
        let fd = reader
            .as_fd()
            .try_clone_to_owned()
            .map_err(|_| CliPromptError::HiddenInputUnavailable)?;
        let original = tcgetattr(&fd).map_err(|_| CliPromptError::HiddenInputUnavailable)?;
        let masked_flags =
            LocalModes::ECHO | LocalModes::ECHONL | LocalModes::ICANON | LocalModes::ISIG;
        let mut hidden = original.clone();
        hidden.local_modes.remove(masked_flags);
        hidden.special_codes[SpecialCodeIndex::VMIN] = 1;
        hidden.special_codes[SpecialCodeIndex::VTIME] = 0;

        tcsetattr(&fd, OptionalActions::Flush, &hidden)
            .map_err(|_| CliPromptError::HiddenInputUnavailable)?;

        let mut guard = TermiosGuard {
            fd,
            original,
            output,
            write_newline: false,
        };

        let applied = tcgetattr(&guard.fd).map_err(|_| CliPromptError::HiddenInputUnavailable)?;
        if applied.local_modes.intersects(masked_flags) {
            return Err(CliPromptError::HiddenInputUnavailable);
        }

        guard
            .output
            .write_all(prompt.as_bytes())
            .map_err(|_| CliPromptError::Io)?;
        guard.output.flush().map_err(|_| CliPromptError::Io)?;
        guard.write_newline = true;

        read_secret_bytes(reader)
    }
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
    use std::io::Cursor;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::contracts::{ModelLevel, ModelPolicy, Provider, Task};
    use crate::error::ErrorCode;
    use crate::store::{InMemoryKeyStore, KeyStore};
    use crate::transport::{HttpBody, HttpMethod, HttpRequest, HttpResponse, HttpTransport};

    const ENV_NAME: &str = "OPENROUTER_API_KEY";
    const ENV_KEY: &str = "synthetic-environment-key";
    const APP_KEY: &str = "synthetic-new-app-key";

    struct ScriptedTransport {
        handler: Box<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>,
    }

    impl HttpTransport for ScriptedTransport {
        fn send(
            &self,
            request: &HttpRequest,
        ) -> std::result::Result<HttpResponse, crate::transport::TransportError> {
            Ok((self.handler)(request))
        }
    }

    fn accept_response() -> HttpResponse {
        HttpResponse {
            status_code: 200,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: HttpBody::Bytes(br#"{"data":{"is_management_key":false}}"#.to_vec()),
        }
    }

    fn reject_response(status: u16) -> HttpResponse {
        HttpResponse {
            status_code: status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: HttpBody::Bytes(br#"{"error":{"message":"bad key"}}"#.to_vec()),
        }
    }

    fn make_client(
        env_key: Option<&str>,
        store: Option<Arc<dyn KeyStore>>,
        handler: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
    ) -> Client {
        let env_value = env_key.map(str::to_owned);
        Client::with_options(
            [Task::new("summary", ModelPolicy::Level(ModelLevel::Small)).unwrap()],
            crate::client::ClientOptions {
                key_store: store,
                environment: Some(Arc::new(move |name| {
                    (name == ENV_NAME).then(|| env_value.clone()).flatten()
                })),
                transport: Some(Arc::new(ScriptedTransport {
                    handler: Box::new(handler),
                })),
            },
        )
        .unwrap()
    }

    fn no_requests(_: &HttpRequest) -> HttpResponse {
        panic!("unexpected HTTP request");
    }

    fn no_secret(_: &str) -> std::result::Result<String, CliPromptError> {
        panic!("unexpected secret prompt");
    }

    fn script(
        items: impl IntoIterator<Item = std::result::Result<&'static str, CliPromptError>>,
    ) -> impl FnMut(&str) -> std::result::Result<String, CliPromptError> {
        let mut queue: VecDeque<_> = items.into_iter().collect();
        move |_| queue.pop_front().unwrap().map(str::to_owned)
    }

    #[test]
    fn cancelling_or_declining_has_no_side_effects() {
        let cases: &[(&[std::result::Result<&str, CliPromptError>], bool)] = &[
            (&[Ok("")], true),
            (&[Ok("other-provider")], true),
            (&[Err(CliPromptError::Eof)], true),
            (&[Err(CliPromptError::Interrupted)], true),
            (&[Err(CliPromptError::Io)], true),
            (&[Ok("openrouter"), Err(CliPromptError::Interrupted)], true),
            (&[Ok("openrouter"), Ok("")], true),
            (&[Ok("openrouter"), Ok("maybe")], true),
            (&[Ok("openrouter"), Ok("no")], false),
            (&[Ok("openrouter"), Ok("no"), Ok("no")], true),
            (
                &[Ok("openrouter"), Ok("no"), Err(CliPromptError::Eof)],
                true,
            ),
        ];

        for &(answers, with_store) in cases {
            for secret in [Ok(""), Ok("   ")] {
                let store = Arc::new(InMemoryKeyStore::new());
                let client = make_client(None, Some(store.clone()), no_requests);
                let result = configure_cli_with(
                    &client,
                    script([Ok("openrouter"), Ok("yes")]),
                    script([secret]),
                    |_| {},
                )
                .unwrap();
                assert_eq!(result, None);
                assert_eq!(store.get_key(Provider::OpenRouter).unwrap(), None);
            }

            let store = Arc::new(InMemoryKeyStore::new());
            let client = make_client(
                Some(ENV_KEY),
                with_store.then(|| store.clone() as Arc<dyn KeyStore>),
                no_requests,
            );
            let result =
                configure_cli_with(&client, script(answers.iter().copied()), no_secret, |_| {})
                    .unwrap();
            assert_eq!(result, None);
            assert_eq!(store.get_key(Provider::OpenRouter).unwrap(), None);
        }
    }

    #[test]
    fn invalid_provider_prints_guidance_and_cancels() {
        let client = make_client(Some(ENV_KEY), None, no_requests);
        let mut output = Vec::new();
        let result = configure_cli_with(&client, script([Ok("unknown")]), no_secret, |line| {
            output.push(line.to_owned());
        })
        .unwrap();
        assert_eq!(result, None);
        assert!(
            output
                .iter()
                .any(|line| line == "Choose one of the listed provider IDs.")
        );
    }

    #[test]
    fn environment_key_is_verified_only_after_affirmative_input() {
        let approved = Arc::new(AtomicBool::new(false));
        let approved_check = Arc::clone(&approved);
        let client = make_client(Some(ENV_KEY), None, move |req| {
            assert!(approved_check.load(Ordering::SeqCst));
            assert_eq!(req.method, HttpMethod::Get);
            assert!(req.url.ends_with("/api/v1/key"));
            assert!(
                req.headers
                    .iter()
                    .any(|(k, v)| k == "Authorization" && v == &format!("Bearer {ENV_KEY}"))
            );
            accept_response()
        });

        let mut prompts = Vec::new();
        let mut output = Vec::new();
        let result = configure_cli_with(
            &client,
            |prompt| {
                prompts.push(prompt.to_owned());
                if prompt.contains(ENV_NAME) {
                    approved.store(true, Ordering::SeqCst);
                    Ok(" YES ".to_owned())
                } else {
                    Ok("openrouter".to_owned())
                }
            },
            no_secret,
            |line| output.push(line.to_owned()),
        )
        .unwrap();

        assert_eq!(
            result,
            Some(Settings::new(
                Provider::OpenRouter,
                CredentialSource::Environment
            ))
        );
        assert!(
            output
                .iter()
                .any(|line| line == "https://openrouter.ai/settings/keys")
        );
        assert!(
            output
                .iter()
                .any(|line| line == "Create a regular API key on your OpenRouter API Keys page.")
        );
        assert!(prompts[1].contains(ENV_NAME));
        assert!(
            output
                .iter()
                .chain(prompts.iter())
                .all(|line| !line.contains(ENV_KEY))
        );
    }

    #[test]
    fn disappearing_environment_key_propagates_missing_key() {
        let present = Arc::new(Mutex::new(true));
        let env_flag = Arc::clone(&present);
        let client = Client::with_options(
            [Task::new("summary", ModelPolicy::Level(ModelLevel::Small)).unwrap()],
            crate::client::ClientOptions {
                key_store: None,
                environment: Some(Arc::new(move |name| {
                    (name == ENV_NAME && *env_flag.lock().unwrap()).then(|| ENV_KEY.to_owned())
                })),
                transport: Some(Arc::new(ScriptedTransport {
                    handler: Box::new(no_requests),
                })),
            },
        )
        .unwrap();

        let err = configure_cli_with(
            &client,
            |prompt| {
                if prompt.contains(ENV_NAME) {
                    *present.lock().unwrap() = false;
                    Ok("yes".to_owned())
                } else {
                    Ok("openrouter".to_owned())
                }
            },
            no_secret,
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::MissingKey);
    }

    #[test]
    fn missing_env_and_no_store_prints_guidance() {
        let client = make_client(None, None, no_requests);
        let mut output = Vec::new();
        let result = configure_cli_with(&client, script([Ok("openrouter")]), no_secret, |line| {
            output.push(line.to_owned());
        })
        .unwrap();
        assert_eq!(result, None);
        assert!(
            output
                .iter()
                .any(|line| line == "OPENROUTER_API_KEY is missing or empty.")
        );
        assert!(
            output
                .iter()
                .any(|line| line == "Dedicated app keys require an application credential store.")
        );
    }

    #[test]
    fn app_key_flow_handles_cancel_unavailable_accept_and_rejection() {
        for err in [
            CliPromptError::Eof,
            CliPromptError::Interrupted,
            CliPromptError::Io,
            CliPromptError::HiddenInputUnavailable,
        ] {
            for secret in [Ok(""), Ok("   ")] {
                let store = Arc::new(InMemoryKeyStore::new());
                let client = make_client(None, Some(store.clone()), no_requests);
                let result = configure_cli_with(
                    &client,
                    script([Ok("openrouter"), Ok("yes")]),
                    script([secret]),
                    |_| {},
                )
                .unwrap();
                assert_eq!(result, None);
                assert_eq!(store.get_key(Provider::OpenRouter).unwrap(), None);
            }

            let store = Arc::new(InMemoryKeyStore::new());
            let client = make_client(None, Some(store.clone()), no_requests);
            let mut output = Vec::new();
            let result = configure_cli_with(
                &client,
                script([Ok("openrouter"), Ok("yes")]),
                |_| Err(err),
                |line| output.push(line.to_owned()),
            )
            .unwrap();
            assert_eq!(result, None);
            assert_eq!(store.get_key(Provider::OpenRouter).unwrap(), None);
            assert_eq!(
                output
                    .iter()
                    .any(|line| line == "This terminal cannot hide key input."),
                err == CliPromptError::HiddenInputUnavailable
            );
        }

        for secret in [Ok(""), Ok("   ")] {
            let store = Arc::new(InMemoryKeyStore::new());
            let client = make_client(None, Some(store.clone()), no_requests);
            let result = configure_cli_with(
                &client,
                script([Ok("openrouter"), Ok("yes")]),
                script([secret]),
                |_| {},
            )
            .unwrap();
            assert_eq!(result, None);
            assert_eq!(store.get_key(Provider::OpenRouter).unwrap(), None);
        }

        let store = Arc::new(InMemoryKeyStore::new());
        let client = make_client(None, Some(store.clone()), |req| {
            assert!(
                req.headers
                    .iter()
                    .any(|(k, v)| k == "Authorization" && v == &format!("Bearer {APP_KEY}"))
            );
            accept_response()
        });
        let result = configure_cli_with(
            &client,
            script([Ok("openrouter"), Ok("yes")]),
            script([Ok(APP_KEY)]),
            |_| {},
        )
        .unwrap();
        assert_eq!(
            result,
            Some(Settings::new(
                Provider::OpenRouter,
                CredentialSource::AppKey
            ))
        );
        assert_eq!(
            store.get_key(Provider::OpenRouter).unwrap(),
            Some(APP_KEY.to_owned())
        );

        let store_rejected = Arc::new(InMemoryKeyStore::new());
        let client_rejected =
            make_client(None, Some(store_rejected.clone()), |_| reject_response(401));
        let err = configure_cli_with(
            &client_rejected,
            script([Ok("openrouter"), Ok("yes")]),
            script([Ok(APP_KEY)]),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err.code(), ErrorCode::KeyRejected);
        assert_eq!(store_rejected.get_key(Provider::OpenRouter).unwrap(), None);
    }

    #[test]
    fn secret_byte_reader_handles_editing_ctrl_c_ctrl_d_and_line_endings() {
        let mut cursor = Cursor::new(b"ab\x7fc\x08\xc3\xa9\x7fd\r".to_vec());
        assert_eq!(read_secret_bytes(&mut cursor).unwrap(), "ad");

        let mut lf = Cursor::new(b"secret\n".to_vec());
        assert_eq!(read_secret_bytes(&mut lf).unwrap(), "secret");

        let mut ctrl_c = Cursor::new(b"part\x03".to_vec());
        assert_eq!(
            read_secret_bytes(&mut ctrl_c).unwrap_err(),
            CliPromptError::Interrupted
        );

        let mut ctrl_d = Cursor::new(b"part\x04".to_vec());
        assert_eq!(
            read_secret_bytes(&mut ctrl_d).unwrap_err(),
            CliPromptError::Eof
        );

        let mut empty = Cursor::new(Vec::<u8>::new());
        assert_eq!(
            read_secret_bytes(&mut empty).unwrap_err(),
            CliPromptError::Eof
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_hidden_reader_rejects_non_tty_fd() {
        let mut file = std::fs::File::open("/dev/null").unwrap();
        let mut out = Vec::new();
        let err = unix::read_secret_with_streams("Key: ", &mut file, &mut out).unwrap_err();
        assert_eq!(err, CliPromptError::HiddenInputUnavailable);
        assert_eq!(out, Vec::<u8>::new());
    }

    #[cfg(unix)]
    #[test]
    fn unix_hidden_reader_masks_and_restores_termios_on_pty() {
        use rustix::fs::{Mode, OFlags, open};
        use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
        use rustix::termios::{
            LocalModes, OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr,
        };

        let controller = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&controller).unwrap();
        unlockpt(&controller).unwrap();
        let replica_name = ptsname(&controller, Vec::new()).unwrap();
        let replica = open(
            replica_name.as_c_str(),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();

        let masked_flags =
            LocalModes::ECHO | LocalModes::ECHONL | LocalModes::ICANON | LocalModes::ISIG;
        let mut original = tcgetattr(&replica).unwrap();
        original.local_modes.insert(masked_flags);
        tcsetattr(&replica, OptionalActions::Now, &original).unwrap();
        let original = tcgetattr(&replica).unwrap();

        for (input, expected) in [
            (&b"s3cr3t\r"[..], Ok("s3cr3t".to_owned())),
            (&b"part\x03"[..], Err(CliPromptError::Interrupted)),
        ] {
            let mut controller_file = std::fs::File::from(controller.try_clone().unwrap());
            let replica_probe = replica.try_clone().unwrap();
            let driver = std::thread::spawn(move || {
                let mut buf = [0u8; 64];
                let mut read_prompt = Vec::new();
                while !read_prompt.ends_with(b"Key: ") {
                    let n = controller_file.read(&mut buf).unwrap();
                    assert!(n > 0);
                    read_prompt.extend_from_slice(&buf[..n]);
                }
                let active = tcgetattr(&replica_probe).unwrap();
                assert!(!active.local_modes.intersects(masked_flags));
                assert_eq!(active.special_codes[SpecialCodeIndex::VMIN], 1);
                assert_eq!(active.special_codes[SpecialCodeIndex::VTIME], 0);
                controller_file.write_all(input).unwrap();
                controller_file.flush().unwrap();
                let mut trailer = Vec::new();
                let mut byte = [0u8; 1];
                while !trailer.ends_with(b"\n") {
                    let n = controller_file.read(&mut byte).unwrap();
                    assert!(n > 0);
                    trailer.extend_from_slice(&byte[..n]);
                }
                trailer
            });

            let mut replica_reader = std::fs::File::from(replica.try_clone().unwrap());
            let mut replica_writer = std::fs::File::from(replica.try_clone().unwrap());
            let result =
                unix::read_secret_with_streams("Key: ", &mut replica_reader, &mut replica_writer);
            assert_eq!(result, expected);
            let trailer = driver.join().unwrap();
            assert!(trailer.ends_with(b"\n"));
            let restored = tcgetattr(&replica).unwrap();
            assert_eq!(restored.local_modes, original.local_modes);
            assert_eq!(restored.input_modes, original.input_modes);
            assert_eq!(restored.output_modes, original.output_modes);
            assert_eq!(restored.control_modes, original.control_modes);
            assert_eq!(
                restored.special_codes[SpecialCodeIndex::VMIN],
                original.special_codes[SpecialCodeIndex::VMIN]
            );
            assert_eq!(
                restored.special_codes[SpecialCodeIndex::VTIME],
                original.special_codes[SpecialCodeIndex::VTIME]
            );
        }
    }
}
