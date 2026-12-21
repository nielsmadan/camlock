#[derive(Clone, Debug, Default)]
struct SchemaUri {
    scheme: Option<String>,
    authority: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

fn first_index_of(text: &str, start: usize, delimiters: &[u8]) -> usize {
    let bytes = text.as_bytes();
    bytes
        .get(start..)
        .and_then(|slice| slice.iter().position(|byte| delimiters.contains(byte)))
        .map_or(bytes.len(), |offset| start + offset)
}

fn is_scheme(text: &str) -> bool {
    let mut bytes = text.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
}

fn parse_uri(text: &str) -> SchemaUri {
    let mut uri = SchemaUri::default();
    let mut position = 0;
    let colon = first_index_of(text, 0, b":/?#");
    if text.as_bytes().get(colon) == Some(&b':')
        && let Some(candidate) = text.get(..colon)
        && is_scheme(candidate)
    {
        uri.scheme = Some(candidate.to_owned());
        position = colon + 1;
    }
    if text
        .get(position..)
        .is_some_and(|rest| rest.starts_with("//"))
    {
        let auth_start = position + 2;
        let end = first_index_of(text, auth_start, b"/?#");
        uri.authority = text.get(auth_start..end).map(str::to_owned);
        position = end;
    }
    let path_end = first_index_of(text, position, b"?#");
    text.get(position..path_end)
        .unwrap_or("")
        .clone_into(&mut uri.path);
    position = path_end;
    if text.as_bytes().get(position) == Some(&b'?') {
        let query_start = position + 1;
        let end = first_index_of(text, query_start, b"#");
        uri.query = text.get(query_start..end).map(str::to_owned);
        position = end;
    }
    if text.as_bytes().get(position) == Some(&b'#') {
        uri.fragment = text.get(position + 1..).map(str::to_owned);
    }
    uri
}

fn uri_text(uri: &SchemaUri) -> String {
    let mut result = String::new();
    if let Some(scheme) = &uri.scheme {
        result.push_str(scheme);
        result.push(':');
    }
    if let Some(authority) = &uri.authority {
        result.push_str("//");
        result.push_str(authority);
    }
    result.push_str(&uri.path);
    if let Some(query) = &uri.query {
        result.push('?');
        result.push_str(query);
    }
    if let Some(fragment) = &uri.fragment {
        result.push('#');
        result.push_str(fragment);
    }
    result
}

fn remove_last_segment(output: &mut String) {
    if let Some(slash) = output.rfind('/') {
        output.truncate(slash);
    } else {
        output.clear();
    }
}

fn remove_dot_segments(path: &str) -> String {
    let mut input = path;
    let mut output = String::with_capacity(path.len());
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix("../") {
            input = rest;
        } else if let Some(rest) = input.strip_prefix("./") {
            input = rest;
        } else if input.starts_with("/./") {
            input = input.get(2..).unwrap_or("");
        } else if input == "/." {
            input = "/";
        } else if input.starts_with("/../") {
            input = input.get(3..).unwrap_or("");
            remove_last_segment(&mut output);
        } else if input == "/.." {
            input = "/";
            remove_last_segment(&mut output);
        } else if input == "." || input == ".." {
            input = "";
        } else {
            let search_start = usize::from(input.starts_with('/'));
            let end = input
                .get(search_start..)
                .and_then(|rest| rest.find('/'))
                .map_or(input.len(), |offset| search_start + offset);
            if let Some(segment) = input.get(..end) {
                output.push_str(segment);
            }
            input = input.get(end..).unwrap_or("");
        }
    }
    output
}

fn merged_path(base: &SchemaUri, relative: &str) -> String {
    if base.authority.is_some() && base.path.is_empty() {
        let mut out = String::with_capacity(relative.len() + 1);
        out.push('/');
        out.push_str(relative);
        return out;
    }
    let Some(slash) = base.path.rfind('/') else {
        return relative.to_owned();
    };
    let prefix = base.path.get(..=slash).unwrap_or("");
    let mut out = String::with_capacity(prefix.len() + relative.len());
    out.push_str(prefix);
    out.push_str(relative);
    out
}

fn resolving(base: &SchemaUri, reference: &SchemaUri) -> SchemaUri {
    let mut target = SchemaUri {
        scheme: reference.scheme.clone(),
        authority: reference.authority.clone(),
        path: remove_dot_segments(&reference.path),
        query: reference.query.clone(),
        fragment: reference.fragment.clone(),
    };
    if reference.scheme.is_some() {
        return target;
    }
    target.scheme.clone_from(&base.scheme);
    if reference.authority.is_some() {
        return target;
    }
    target.authority.clone_from(&base.authority);
    if reference.path.is_empty() {
        target.path.clone_from(&base.path);
        if target.query.is_none() {
            target.query.clone_from(&base.query);
        }
    } else if !reference.path.starts_with('/') {
        target.path = remove_dot_segments(&merged_path(base, &reference.path));
    }
    target
}

pub(super) fn resolve_uri(reference: &str, base: &str) -> String {
    if base.is_empty() {
        return reference.to_owned();
    }
    if reference.is_empty() {
        return base.to_owned();
    }
    uri_text(&resolving(&parse_uri(base), &parse_uri(reference)))
}

pub(super) fn split_fragment(uri: &str) -> (String, String) {
    let mut parsed = parse_uri(uri);
    let fragment = parsed.fragment.take().unwrap_or_default();
    (uri_text(&parsed), fragment)
}

pub(super) fn strip_trailing_hashes(text: &str) -> &str {
    text.trim_end_matches('#')
}

const fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%'
            && let (Some(&hi_byte), Some(&lo_byte)) = (bytes.get(index + 1), bytes.get(index + 2))
            && let (Some(hi), Some(lo)) = (hex_value(hi_byte), hex_value(lo_byte))
        {
            output.push((hi << 4) | lo);
            index += 3;
        } else {
            output.push(byte);
            index += 1;
        }
    }
    String::from_utf8(output).ok()
}

pub(super) fn pointer_segments(pointer: &str) -> Option<Vec<String>> {
    if !pointer.starts_with('/') {
        return None;
    }
    let decoded = percent_decode(pointer)?;
    let rest = decoded.strip_prefix('/')?;
    Some(rest.split('/').map(str::to_owned).collect())
}

pub(super) fn unescape_pointer_segment(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}

pub(super) fn pointer_array_index(segment: &str) -> Option<usize> {
    if segment == "0" {
        return Some(0);
    }
    let first = segment.bytes().next()?;
    if !matches!(first, b'1'..=b'9') || !segment.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    segment.parse::<usize>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_dot_segments_preserves_leading_slashes() {
        assert_eq!(remove_dot_segments("/a/b/c/./../../g"), "/a/g");
        assert_eq!(remove_dot_segments("mid/content=5/../6"), "mid/6");
        assert_eq!(remove_dot_segments("/./a"), "/a");
        assert_eq!(remove_dot_segments("/a/../b"), "/b");
        assert_eq!(remove_dot_segments("/a/.."), "/");
        assert_eq!(remove_dot_segments("/a/."), "/a/");
        assert_eq!(remove_dot_segments("../a"), "a");
        assert_eq!(remove_dot_segments("./a"), "a");
        assert_eq!(remove_dot_segments("."), "");
        assert_eq!(remove_dot_segments(".."), "");
    }

    #[test]
    fn resolve_uri_handles_dot_segments() {
        assert_eq!(
            resolve_uri("../shared.json", "https://example.com/v1/sub/root.json"),
            "https://example.com/v1/shared.json"
        );
        assert_eq!(
            resolve_uri("schemas/./item.json", "https://example.com/v1/root.json"),
            "https://example.com/v1/schemas/item.json"
        );
        assert_eq!(
            resolve_uri("/abs/./../item.json", "https://example.com/v1/root.json"),
            "https://example.com/item.json"
        );
    }

    #[test]
    fn pointer_helpers_decode_and_validate_indices() {
        assert_eq!(
            pointer_segments("/a%20b/c~1d/0"),
            Some(vec!["a b".to_owned(), "c~1d".to_owned(), "0".to_owned()])
        );
        assert_eq!(pointer_segments("missing-slash"), None);
        assert_eq!(pointer_segments("/bad%FFutf8"), None);
        assert_eq!(unescape_pointer_segment("a~1b~0c~01d"), "a/b~c~1d");
        assert_eq!(pointer_array_index("0"), Some(0));
        assert_eq!(pointer_array_index("12"), Some(12));
        assert_eq!(pointer_array_index("01"), None);
        assert_eq!(pointer_array_index(""), None);
        assert_eq!(pointer_array_index("-1"), None);
        assert_eq!(pointer_array_index("1a"), None);
    }
}
