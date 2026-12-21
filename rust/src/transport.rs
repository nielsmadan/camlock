use std::fmt;
use std::time::Duration;

use crate::internal::strip_unicode_whitespace;

pub(crate) const MAX_RESPONSE_BODY_BYTES: usize = 16 * 1024 * 1024;
#[cfg(feature = "ureq")]
const MAX_TRANSPORT_TIMEOUT: Duration = Duration::from_secs(1_000_000_000);
#[cfg(feature = "ureq")]
const READ_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Delete,
}

impl HttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Delete => "DELETE",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    Timeout,
    Network,
    InvalidResponse,
    InvalidRequest,
}

#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &"<redacted>")
            .field("body", &"<redacted>")
            .field("timeout", &self.timeout)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum HttpBody {
    Bytes(Vec<u8>),
    Error(TransportError),
}

impl fmt::Debug for HttpBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bytes(_) => f.write_str("Bytes(<redacted>)"),
            Self::Error(err) => f.debug_tuple("Error").field(err).finish(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status_code: u16,
    pub headers: Vec<(String, String)>,
    pub body: HttpBody,
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status_code", &self.status_code)
            .field("headers", &"<redacted>")
            .field("body", &"<redacted>")
            .finish()
    }
}

pub trait HttpTransport: Send + Sync {
    fn send(&self, request: &HttpRequest) -> std::result::Result<HttpResponse, TransportError>;
}

pub(crate) fn has_identity_content_encoding(headers: &[(String, String)]) -> bool {
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("content-encoding") {
            continue;
        }
        for token in value.split(',') {
            let trimmed = strip_unicode_whitespace(token);
            if !trimmed.eq_ignore_ascii_case("identity") {
                return false;
            }
        }
    }
    true
}

pub(crate) fn has_oversized_content_length(headers: &[(String, String)]) -> bool {
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        let trimmed = value.trim_ascii();
        if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let Ok(length) = trimmed.parse::<u64>() else {
            return true;
        };
        if length > MAX_RESPONSE_BODY_BYTES as u64 {
            return true;
        }
    }
    false
}

#[cfg(feature = "ureq")]
pub struct UreqTransport {
    agent: ureq::Agent,
}

#[cfg(feature = "ureq")]
impl UreqTransport {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .max_redirects(0)
            .accept_encoding("identity")
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
        }
    }
}

#[cfg(feature = "ureq")]
impl Default for UreqTransport {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "ureq")]
impl HttpTransport for UreqTransport {
    fn send(&self, request: &HttpRequest) -> std::result::Result<HttpResponse, TransportError> {
        if request.timeout.is_zero() {
            return Err(TransportError::InvalidRequest);
        }
        let clamped_timeout = request.timeout.min(MAX_TRANSPORT_TIMEOUT);
        let response = match request.method {
            HttpMethod::Get => {
                if request.body.is_some() {
                    return Err(TransportError::InvalidRequest);
                }
                let mut builder = self.agent.get(&request.url);
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                apply_timeouts(builder.config(), clamped_timeout)
                    .build()
                    .call()
            }
            HttpMethod::Delete => {
                if request.body.is_some() {
                    return Err(TransportError::InvalidRequest);
                }
                let mut builder = self.agent.delete(&request.url);
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                apply_timeouts(builder.config(), clamped_timeout)
                    .build()
                    .call()
            }
            HttpMethod::Post => {
                let mut builder = self.agent.post(&request.url);
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                let builder = apply_timeouts(builder.config(), clamped_timeout).build();
                match request.body.as_deref() {
                    Some(bytes) => builder.send(bytes),
                    None => builder.send_empty(),
                }
            }
        }
        .map_err(|err| classify_ureq_error(&err))?;

        let status_code = response.status().as_u16();
        let mut encoding_non_utf8 = false;
        let mut headers = Vec::with_capacity(response.headers().len());
        for (name, value) in response.headers() {
            let value_str = value.to_str().map_or_else(
                |_| {
                    if name.as_str().eq_ignore_ascii_case("content-encoding") {
                        encoding_non_utf8 = true;
                    }
                    "\u{FFFD}".to_owned()
                },
                str::to_owned,
            );
            headers.push((name.as_str().to_owned(), value_str));
        }

        let declared_too_large = response
            .body()
            .content_length()
            .is_some_and(|len| len > MAX_RESPONSE_BODY_BYTES as u64)
            || has_oversized_content_length(&headers);
        if encoding_non_utf8 || !has_identity_content_encoding(&headers) || declared_too_large {
            return Ok(HttpResponse {
                status_code,
                headers,
                body: HttpBody::Error(TransportError::InvalidResponse),
            });
        }

        let body = read_body_bounded(response.into_body());
        Ok(HttpResponse {
            status_code,
            headers,
            body,
        })
    }
}

#[cfg(feature = "ureq")]
fn apply_timeouts<T>(
    builder: ureq::config::ConfigBuilder<ureq::typestate::RequestScope<T>>,
    timeout: Duration,
) -> ureq::config::ConfigBuilder<ureq::typestate::RequestScope<T>> {
    let duration = Some(timeout);
    builder
        .timeout_resolve(duration)
        .timeout_connect(duration)
        .timeout_send_request(duration)
        .timeout_send_body(duration)
        .timeout_recv_response(duration)
        .timeout_recv_body(duration)
}

#[cfg(feature = "ureq")]
fn read_body_bounded(body: ureq::Body) -> HttpBody {
    use std::io::Read;

    let mut reader = body
        .into_with_config()
        .limit((MAX_RESPONSE_BODY_BYTES + 1) as u64)
        .reader();
    let mut output = Vec::new();
    let mut chunk = vec![0_u8; READ_CHUNK_BYTES];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return HttpBody::Bytes(output),
            Ok(read) => {
                if output.len().saturating_add(read) > MAX_RESPONSE_BODY_BYTES {
                    return HttpBody::Error(TransportError::InvalidResponse);
                }
                let Some(slice) = chunk.get(..read) else {
                    return HttpBody::Error(TransportError::InvalidResponse);
                };
                output.extend_from_slice(slice);
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return HttpBody::Error(classify_io_error(&err)),
        }
    }
}

#[cfg(feature = "ureq")]
fn classify_ureq_error(err: &ureq::Error) -> TransportError {
    match err {
        ureq::Error::Timeout(_) => TransportError::Timeout,
        ureq::Error::BadUri(_) | ureq::Error::Http(_) => TransportError::InvalidRequest,
        ureq::Error::BodyExceedsLimit(_)
        | ureq::Error::Protocol(_)
        | ureq::Error::LargeResponseHeader(_, _) => TransportError::InvalidResponse,
        ureq::Error::Io(io_err) => classify_io_error(io_err),
        _ => TransportError::Network,
    }
}

#[cfg(feature = "ureq")]
fn classify_io_error(err: &std::io::Error) -> TransportError {
    if let Some(inner) = err.get_ref().and_then(|source| source.downcast_ref()) {
        return classify_ureq_error(inner);
    }
    match err.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => TransportError::Timeout,
        _ => TransportError::Network,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_response_debug_redacts_headers_and_body() {
        let req = HttpRequest {
            method: HttpMethod::Post,
            url: "https://example.invalid/v1/key".to_owned(),
            headers: vec![("Authorization".to_owned(), "Bearer secret-key".to_owned())],
            body: Some(b"secret prompt".to_vec()),
            timeout: Duration::from_secs(10),
        };
        let request_debug = format!("{req:?}");
        assert!(!request_debug.contains("secret-key"));
        assert!(!request_debug.contains("Authorization"));
        assert!(!request_debug.contains("secret prompt"));

        let res = HttpResponse {
            status_code: 200,
            headers: vec![("Set-Cookie".to_owned(), "session=secret".to_owned())],
            body: HttpBody::Bytes(b"raw provider response".to_vec()),
        };
        let response_debug = format!("{res:?}");
        assert!(response_debug.contains("200"));
        assert!(!response_debug.contains("session=secret"));
        assert!(!response_debug.contains("raw provider response"));
    }

    #[test]
    fn content_encoding_requires_identity_tokens() {
        assert!(has_identity_content_encoding(&[]));
        assert!(has_identity_content_encoding(&[(
            "Content-Encoding".to_owned(),
            "identity".to_owned()
        )]));
        assert!(has_identity_content_encoding(&[(
            "content-encoding".to_owned(),
            " IDENTITY , identity ".to_owned()
        )]));
        assert!(!has_identity_content_encoding(&[(
            "Content-Encoding".to_owned(),
            String::new()
        )]));
        assert!(!has_identity_content_encoding(&[(
            "Content-Encoding".to_owned(),
            "identity, ".to_owned()
        )]));
        assert!(!has_identity_content_encoding(&[(
            "Content-Encoding".to_owned(),
            "gzip".to_owned()
        )]));
        assert!(!has_identity_content_encoding(&[
            ("Content-Encoding".to_owned(), "identity".to_owned()),
            ("content-encoding".to_owned(), "br".to_owned()),
        ]));
    }
}

#[cfg(all(test, feature = "ureq"))]
mod ureq_tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::*;

    fn spawn_server(
        handler: impl FnOnce(TcpStream) + Send + 'static,
    ) -> std::io::Result<(String, thread::JoinHandle<()>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let handle = thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                handler(stream);
            }
        });
        Ok((format!("http://{addr}"), handle))
    }

    fn read_request_and_body(stream: &mut TcpStream) -> (Vec<String>, Vec<u8>) {
        use std::io::Read;

        let mut reader = BufReader::new(stream);
        let mut lines = Vec::new();
        let mut content_length = 0_usize;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    let trimmed = line.trim_end().to_owned();
                    if let Some((name, value)) = trimmed.split_once(':')
                        && name.trim().eq_ignore_ascii_case("content-length")
                        && let Ok(len) = value.trim().parse::<usize>()
                    {
                        content_length = len;
                    }
                    lines.push(trimmed);
                }
            }
        }
        let mut body = vec![0_u8; content_length];
        if content_length > 0 && reader.read_exact(&mut body).is_err() {
            body.clear();
        }
        (lines, body)
    }

    fn read_request_headers(stream: &mut TcpStream) -> Vec<String> {
        read_request_and_body(stream).0
    }

    fn get_request(url: String, timeout: Duration) -> HttpRequest {
        HttpRequest {
            method: HttpMethod::Get,
            url,
            headers: vec![("Accept".to_owned(), "application/json".to_owned())],
            body: None,
            timeout,
        }
    }

    #[test]
    fn sends_identity_accept_encoding_and_does_not_follow_redirects()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let seen_headers = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = Arc::clone(&seen_headers);
        let (base, handle) = spawn_server(move |mut stream| {
            let headers = read_request_headers(&mut stream);
            if let Ok(mut guard) = seen_clone.lock() {
                *guard = headers;
            }
            let _ = stream.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
            );
        })?;

        let transport = UreqTransport::new();
        let response = transport
            .send(&get_request(base, Duration::from_secs(5)))
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle.join();

        assert_eq!(response.status_code, 302);
        assert_eq!(response.body, HttpBody::Bytes(b"{}".to_vec()));
        let headers = seen_headers.lock().map_err(|_| "poisoned mutex")?.clone();
        assert!(
            headers
                .iter()
                .any(|line| line.eq_ignore_ascii_case("accept-encoding: identity")),
            "headers were: {headers:?}"
        );
        Ok(())
    }

    #[test]
    fn rejects_non_identity_encoding_and_oversized_content_length_preserving_status()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let (base_gzip, handle_gzip) = spawn_server(|mut stream| {
            let _ = read_request_headers(&mut stream);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
            );
        })?;
        let transport = UreqTransport::new();
        let gzip_res = transport
            .send(&get_request(base_gzip, Duration::from_secs(5)))
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_gzip.join();
        assert_eq!(gzip_res.status_code, 200);
        assert_eq!(
            gzip_res.body,
            HttpBody::Error(TransportError::InvalidResponse)
        );

        let declared = MAX_RESPONSE_BODY_BYTES + 1;
        let (base_len, handle_len) = spawn_server(move |mut stream| {
            let _ = read_request_headers(&mut stream);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {declared}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(response.as_bytes());
        })?;
        let len_res = transport
            .send(&get_request(base_len, Duration::from_secs(5)))
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_len.join();
        assert_eq!(len_res.status_code, 200);
        assert_eq!(
            len_res.body,
            HttpBody::Error(TransportError::InvalidResponse)
        );
        Ok(())
    }

    #[test]
    fn rejects_streamed_body_over_16_mib_and_allows_12_mib_body()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let (base_12m, handle_12m) = spawn_server(|mut stream| {
            let _ = read_request_headers(&mut stream);
            let total = 12 * 1024 * 1024;
            let header =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n");
            if stream.write_all(header.as_bytes()).is_err() {
                return;
            }
            let block = vec![b'a'; 64 * 1024];
            let mut remaining = total;
            while remaining > 0 {
                let to_write = remaining.min(block.len());
                let Some(slice) = block.get(..to_write) else {
                    break;
                };
                if stream.write_all(slice).is_err() {
                    break;
                }
                remaining -= to_write;
            }
        })?;
        let transport = UreqTransport::new();
        let ok_res = transport
            .send(&get_request(base_12m, Duration::from_secs(10)))
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_12m.join();
        assert_eq!(ok_res.status_code, 200);
        match ok_res.body {
            HttpBody::Bytes(bytes) => assert_eq!(bytes.len(), 12 * 1024 * 1024),
            HttpBody::Error(err) => return Err(format!("unexpected body error: {err:?}").into()),
        }

        let (base_over, handle_over) = spawn_server(|mut stream| {
            let _ = read_request_headers(&mut stream);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            );
            let block = vec![b'b'; 64 * 1024];
            let mut remaining = MAX_RESPONSE_BODY_BYTES + 1;
            while remaining > 0 {
                let to_write = remaining.min(block.len());
                let Some(slice) = block.get(..to_write) else {
                    break;
                };
                let chunk_header = format!("{to_write:x}\r\n");
                if stream.write_all(chunk_header.as_bytes()).is_err()
                    || stream.write_all(slice).is_err()
                    || stream.write_all(b"\r\n").is_err()
                {
                    break;
                }
                remaining -= to_write;
            }
            let _ = stream.write_all(b"0\r\n\r\n");
        })?;
        let over_res = transport
            .send(&get_request(base_over, Duration::from_secs(10)))
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_over.join();
        assert_eq!(over_res.status_code, 200);
        assert_eq!(
            over_res.body,
            HttpBody::Error(TransportError::InvalidResponse)
        );
        Ok(())
    }

    #[test]
    fn preserves_status_on_body_timeout_and_body_drop()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let (base_timeout, handle_timeout) = spawn_server(|mut stream| {
            let _ = read_request_headers(&mut stream);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n");
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(400));
        })?;
        let transport = UreqTransport::new();
        let timeout_res = transport
            .send(&get_request(base_timeout, Duration::from_millis(120)))
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_timeout.join();
        assert_eq!(timeout_res.status_code, 200);
        assert_eq!(timeout_res.body, HttpBody::Error(TransportError::Timeout));

        let (base_drop, handle_drop) = spawn_server(|mut stream| {
            let _ = read_request_headers(&mut stream);
            let _ = stream.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 100\r\nConnection: close\r\n\r\nhi",
            );
            let _ = stream.flush();
        })?;
        let drop_res = transport
            .send(&get_request(base_drop, Duration::from_secs(5)))
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_drop.join();
        assert_eq!(drop_res.status_code, 502);
        assert_eq!(drop_res.body, HttpBody::Error(TransportError::Network));
        Ok(())
    }

    #[test]
    fn rejects_zero_timeout_and_invalid_uri() {
        let transport = UreqTransport::new();
        assert_eq!(
            transport.send(&get_request(
                "http://127.0.0.1:1".to_owned(),
                Duration::ZERO
            )),
            Err(TransportError::InvalidRequest)
        );
        assert_eq!(
            transport.send(&get_request("not a uri".to_owned(), Duration::from_secs(5))),
            Err(TransportError::InvalidRequest)
        );
    }

    #[test]
    fn supports_post_with_and_without_body() -> std::result::Result<(), Box<dyn std::error::Error>>
    {
        let transport = UreqTransport::new();

        let seen_post_body = Arc::new(Mutex::new((Vec::<String>::new(), Vec::<u8>::new())));
        let post_clone = Arc::clone(&seen_post_body);
        let (base_post, handle_post) = spawn_server(move |mut stream| {
            let (headers, body) = read_request_and_body(&mut stream);
            if let Ok(mut guard) = post_clone.lock() {
                *guard = (headers, body);
            }
            let _ = stream.write_all(
                b"HTTP/1.1 201 Created\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
            );
        })?;
        let post_res = transport
            .send(&HttpRequest {
                method: HttpMethod::Post,
                url: base_post,
                headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                body: Some(b"{\"hello\":1}".to_vec()),
                timeout: Duration::from_secs(5),
            })
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_post.join();
        assert_eq!(post_res.status_code, 201);
        assert_eq!(post_res.body, HttpBody::Bytes(b"{\"ok\":true}".to_vec()));
        let (post_headers, post_body) = seen_post_body.lock().map_err(|_| "poisoned")?.clone();
        assert!(post_headers.first().is_some_and(|l| l.starts_with("POST ")));
        assert_eq!(post_body, b"{\"hello\":1}");

        let seen_empty_post = Arc::new(Mutex::new((Vec::<String>::new(), Vec::<u8>::new())));
        let empty_clone = Arc::clone(&seen_empty_post);
        let (base_empty, handle_empty) = spawn_server(move |mut stream| {
            let (headers, body) = read_request_and_body(&mut stream);
            if let Ok(mut guard) = empty_clone.lock() {
                *guard = (headers, body);
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
        })?;
        let empty_res = transport
            .send(&HttpRequest {
                method: HttpMethod::Post,
                url: base_empty,
                headers: vec![("Accept".to_owned(), "application/json".to_owned())],
                body: None,
                timeout: Duration::from_secs(5),
            })
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_empty.join();
        assert_eq!(empty_res.status_code, 200);
        assert_eq!(empty_res.body, HttpBody::Bytes(b"{}".to_vec()));
        let (empty_headers, empty_body) = seen_empty_post.lock().map_err(|_| "poisoned")?.clone();
        assert!(
            empty_headers
                .first()
                .is_some_and(|l| l.starts_with("POST "))
        );
        assert_eq!(empty_body, [] as [u8; 0]);
        Ok(())
    }

    #[test]
    fn supports_delete_and_rejects_body_on_get_or_delete()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let transport = UreqTransport::new();
        let mut bad_get = get_request("http://127.0.0.1:1".to_owned(), Duration::from_secs(5));
        bad_get.body = Some(b"{}".to_vec());
        assert_eq!(
            transport.send(&bad_get),
            Err(TransportError::InvalidRequest)
        );

        let mut bad_delete = get_request("http://127.0.0.1:1".to_owned(), Duration::from_secs(5));
        bad_delete.method = HttpMethod::Delete;
        bad_delete.body = Some(b"{}".to_vec());
        assert_eq!(
            transport.send(&bad_delete),
            Err(TransportError::InvalidRequest)
        );

        let seen_delete = Arc::new(Mutex::new(Vec::<String>::new()));
        let delete_clone = Arc::clone(&seen_delete);
        let (base_delete, handle_delete) = spawn_server(move |mut stream| {
            let headers = read_request_headers(&mut stream);
            if let Ok(mut guard) = delete_clone.lock() {
                *guard = headers;
            }
            let _ = stream.write_all(
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        })?;
        let delete_res = transport
            .send(&HttpRequest {
                method: HttpMethod::Delete,
                url: base_delete,
                headers: vec![("Authorization".to_owned(), "Bearer tok".to_owned())],
                body: None,
                timeout: Duration::from_secs(5),
            })
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_delete.join();
        assert_eq!(delete_res.status_code, 204);
        assert_eq!(delete_res.body, HttpBody::Bytes(Vec::new()));
        let delete_headers = seen_delete.lock().map_err(|_| "poisoned")?.clone();
        assert!(
            delete_headers
                .first()
                .is_some_and(|l| l.starts_with("DELETE "))
        );
        assert!(
            delete_headers
                .iter()
                .any(|l| l.eq_ignore_ascii_case("authorization: Bearer tok"))
        );
        Ok(())
    }

    #[test]
    fn rejects_non_utf8_content_encoding_and_u64_overflow_content_length_and_allows_exact_16_mib()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let transport = UreqTransport::new();

        let (base_non_utf8, handle_non_utf8) = spawn_server(|mut stream| {
            let _ = read_request_headers(&mut stream);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Encoding: \xff\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
            );
        })?;
        let non_utf8_res = transport
            .send(&get_request(base_non_utf8, Duration::from_secs(5)))
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_non_utf8.join();
        assert_eq!(non_utf8_res.status_code, 200);
        assert_eq!(
            non_utf8_res.body,
            HttpBody::Error(TransportError::InvalidResponse)
        );

        let (base_overflow, handle_overflow) = spawn_server(|mut stream| {
            let _ = read_request_headers(&mut stream);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999999999999999999999999\r\nConnection: close\r\n\r\n",
            );
        })?;
        let overflow_result = transport.send(&get_request(base_overflow, Duration::from_secs(5)));
        let _ = handle_overflow.join();
        match overflow_result {
            Err(TransportError::InvalidResponse) => {}
            Ok(resp) => {
                assert_eq!(resp.status_code, 200);
                assert_eq!(resp.body, HttpBody::Error(TransportError::InvalidResponse));
            }
            Err(other) => return Err(format!("unexpected error: {other:?}").into()),
        }

        let (base_exact, handle_exact) = spawn_server(|mut stream| {
            let _ = read_request_headers(&mut stream);
            let total = MAX_RESPONSE_BODY_BYTES;
            let header =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n");
            if stream.write_all(header.as_bytes()).is_err() {
                return;
            }
            let block = vec![b'c'; 64 * 1024];
            let mut remaining = total;
            while remaining > 0 {
                let to_write = remaining.min(block.len());
                let Some(slice) = block.get(..to_write) else {
                    break;
                };
                if stream.write_all(slice).is_err() {
                    break;
                }
                remaining -= to_write;
            }
        })?;
        let exact_res = transport
            .send(&get_request(base_exact, Duration::from_secs(10)))
            .map_err(|err| format!("{err:?}"))?;
        let _ = handle_exact.join();
        assert_eq!(exact_res.status_code, 200);
        match exact_res.body {
            HttpBody::Bytes(bytes) => assert_eq!(bytes.len(), MAX_RESPONSE_BODY_BYTES),
            HttpBody::Error(err) => return Err(format!("unexpected body error: {err:?}").into()),
        }
        Ok(())
    }
}
