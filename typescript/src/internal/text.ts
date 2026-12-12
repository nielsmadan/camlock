export function isUnicodeSpace(codePoint: number): boolean {
  return (
    (codePoint >= 0x09 && codePoint <= 0x0d) ||
    (codePoint >= 0x1c && codePoint <= 0x20) ||
    codePoint === 0x85 ||
    codePoint === 0xa0 ||
    codePoint === 0x1680 ||
    (codePoint >= 0x2000 && codePoint <= 0x200a) ||
    codePoint === 0x2028 ||
    codePoint === 0x2029 ||
    codePoint === 0x202f ||
    codePoint === 0x205f ||
    codePoint === 0x3000
  );
}

export function copyString(text: string): string {
  // Copy the substring out of its backing response string.
  return ` ${text}`.slice(1);
}

export function isBlank(text: string): boolean {
  for (const ch of text) {
    if (!isUnicodeSpace(ch.codePointAt(0) ?? 0)) return false;
  }
  return true;
}

export function stripUnicodeWhitespace(text: string): string {
  const points = Array.from(text);
  let start = 0;
  let end = points.length;
  while (start < end && isUnicodeSpace(points[start]?.codePointAt(0) ?? 0)) start += 1;
  while (end > start && isUnicodeSpace(points[end - 1]?.codePointAt(0) ?? 0)) end -= 1;
  return points.slice(start, end).join('');
}

export function hasLoneSurrogate(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const unit = text.charCodeAt(i);
    if (unit >= 0xd800 && unit <= 0xdbff) {
      const next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        i += 1;
        continue;
      }
      return true;
    }
    if (unit >= 0xdc00 && unit <= 0xdfff) return true;
  }
  return false;
}

export function isAsciiPrintableNoSpace(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const unit = text.charCodeAt(i);
    if (unit < 0x21 || unit > 0x7e) return false;
  }
  return true;
}
