interface SchemaURI {
  scheme: string | null;
  authority: string | null;
  path: string;
  query: string | null;
  fragment: string | null;
}

function firstIndexOf(text: string, start: number, characters: string): number {
  for (let index = start; index < text.length; index += 1) {
    if (characters.includes(text.charAt(index))) return index;
  }
  return text.length;
}

function isAsciiLetter(code: number): boolean {
  return (code >= 0x41 && code <= 0x5a) || (code >= 0x61 && code <= 0x7a);
}

function isScheme(text: string): boolean {
  if (text.length === 0 || !isAsciiLetter(text.charCodeAt(0))) return false;
  for (let index = 1; index < text.length; index += 1) {
    const code = text.charCodeAt(index);
    if (
      !isAsciiLetter(code) &&
      !(code >= 0x30 && code <= 0x39) &&
      !'+-.'.includes(text.charAt(index))
    ) {
      return false;
    }
  }
  return true;
}

function parseURI(text: string): SchemaURI {
  const uri: SchemaURI = { scheme: null, authority: null, path: '', query: null, fragment: null };
  let position = 0;
  const colon = firstIndexOf(text, 0, ':/?#');
  if (colon < text.length && text[colon] === ':' && isScheme(text.slice(0, colon))) {
    uri.scheme = text.slice(0, colon);
    position = colon + 1;
  }
  if (text.startsWith('//', position)) {
    const end = firstIndexOf(text, position + 2, '/?#');
    uri.authority = text.slice(position + 2, end);
    position = end;
  }
  const pathEnd = firstIndexOf(text, position, '?#');
  uri.path = text.slice(position, pathEnd);
  position = pathEnd;
  if (position < text.length && text[position] === '?') {
    const end = firstIndexOf(text, position + 1, '#');
    uri.query = text.slice(position + 1, end);
    position = end;
  }
  if (position < text.length && text[position] === '#') {
    uri.fragment = text.slice(position + 1);
  }
  return uri;
}

function uriText(uri: SchemaURI): string {
  let result = '';
  if (uri.scheme !== null) result += `${uri.scheme}:`;
  if (uri.authority !== null) result += `//${uri.authority}`;
  result += uri.path;
  if (uri.query !== null) result += `?${uri.query}`;
  if (uri.fragment !== null) result += `#${uri.fragment}`;
  return result;
}

function removeLastSegment(output: string): string {
  const slash = output.lastIndexOf('/');
  return output.slice(0, slash === -1 ? 0 : slash);
}

export function removeDotSegments(path: string): string {
  let input = path;
  let output = '';
  while (input.length > 0) {
    if (input.startsWith('../')) {
      input = input.slice(3);
    } else if (input.startsWith('./')) {
      input = input.slice(2);
    } else if (input.startsWith('/./')) {
      input = input.slice(2);
    } else if (input === '/.') {
      input = '/';
    } else if (input.startsWith('/../')) {
      input = input.slice(3);
      output = removeLastSegment(output);
    } else if (input === '/..') {
      input = '/';
      output = removeLastSegment(output);
    } else if (input === '.' || input === '..') {
      input = '';
    } else {
      const start = input.startsWith('/') ? 1 : 0;
      const slash = input.indexOf('/', start);
      const end = slash === -1 ? input.length : slash;
      output += input.slice(0, end);
      input = input.slice(end);
    }
  }
  return output;
}

function merged(base: SchemaURI, relative: string): string {
  if (base.authority !== null && base.path === '') return `/${relative}`;
  const slash = base.path.lastIndexOf('/');
  return slash === -1 ? relative : base.path.slice(0, slash + 1) + relative;
}

function resolving(base: SchemaURI, reference: SchemaURI): SchemaURI {
  const target: SchemaURI = { ...reference, path: removeDotSegments(reference.path) };
  if (reference.scheme !== null) return target;
  target.scheme = base.scheme;
  if (reference.authority !== null) return target;
  target.authority = base.authority;
  if (reference.path === '') {
    target.path = base.path;
    target.query = reference.query ?? base.query;
  } else if (!reference.path.startsWith('/')) {
    target.path = removeDotSegments(merged(base, reference.path));
  }
  return target;
}

export function resolveURI(reference: string, base: string): string {
  if (base === '') return reference;
  if (reference === '') return base;
  return uriText(resolving(parseURI(base), parseURI(reference)));
}

export function splitFragment(uri: string): { readonly uri: string; readonly fragment: string } {
  const parsed = parseURI(uri);
  const fragment = parsed.fragment ?? '';
  parsed.fragment = null;
  return { uri: uriText(parsed), fragment };
}

export function strippingTrailingHashes(text: string): string {
  let end = text.length;
  while (end > 0 && text.charCodeAt(end - 1) === 0x23) end -= 1;
  return text.slice(0, end);
}

function hexValue(byte: number): number | null {
  if (byte >= 0x30 && byte <= 0x39) return byte - 0x30;
  if (byte >= 0x61 && byte <= 0x66) return byte - 0x61 + 10;
  if (byte >= 0x41 && byte <= 0x46) return byte - 0x41 + 10;
  return null;
}

function percentDecoded(text: string): string | null {
  const bytes = new TextEncoder().encode(text);
  const output = new Uint8Array(bytes.length);
  let length = 0;
  let index = 0;
  while (index < bytes.length) {
    const byte = bytes[index] ?? 0;
    const high = byte === 0x25 && index + 2 < bytes.length ? hexValue(bytes[index + 1] ?? 0) : null;
    const low = high === null ? null : hexValue(bytes[index + 2] ?? 0);
    if (high !== null && low !== null) {
      output[length] = (high << 4) | low;
      index += 3;
    } else {
      output[length] = byte;
      index += 1;
    }
    length += 1;
  }
  try {
    return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(
      output.subarray(0, length),
    );
  } catch {
    return null;
  }
}

export function pointerSegments(pointer: string): string[] | null {
  if (!pointer.startsWith('/')) return null;
  const decoded = percentDecoded(pointer);
  return decoded === null ? null : decoded.slice(1).split('/');
}

export function unescapePointerSegment(segment: string): string {
  return segment.replaceAll('~1', '/').replaceAll('~0', '~');
}

export function pointerArrayIndex(segment: string): number | null {
  return /^(?:0|[1-9][0-9]*)$/.test(segment) ? Number(segment) : null;
}
