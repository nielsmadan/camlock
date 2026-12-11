const CATEGORY_NAMES: readonly (readonly string[])[] = [
  ['L', 'Letter'],
  ['LC', 'Cased_Letter'],
  ['Lu', 'Uppercase_Letter'],
  ['Ll', 'Lowercase_Letter'],
  ['Lt', 'Titlecase_Letter'],
  ['Lm', 'Modifier_Letter'],
  ['Lo', 'Other_Letter'],
  ['M', 'Mark', 'Combining_Mark'],
  ['Mn', 'Nonspacing_Mark'],
  ['Mc', 'Spacing_Mark'],
  ['Me', 'Enclosing_Mark'],
  ['N', 'Number'],
  ['Nd', 'Decimal_Number', 'digit'],
  ['Nl', 'Letter_Number'],
  ['No', 'Other_Number'],
  ['P', 'Punctuation', 'punct'],
  ['Pc', 'Connector_Punctuation'],
  ['Pd', 'Dash_Punctuation'],
  ['Ps', 'Open_Punctuation'],
  ['Pe', 'Close_Punctuation'],
  ['Pi', 'Initial_Punctuation'],
  ['Pf', 'Final_Punctuation'],
  ['Po', 'Other_Punctuation'],
  ['S', 'Symbol'],
  ['Sm', 'Math_Symbol'],
  ['Sc', 'Currency_Symbol'],
  ['Sk', 'Modifier_Symbol'],
  ['So', 'Other_Symbol'],
  ['Z', 'Separator'],
  ['Zs', 'Space_Separator'],
  ['Zl', 'Line_Separator'],
  ['Zp', 'Paragraph_Separator'],
  ['C', 'Other'],
  ['Cc', 'Control', 'cntrl'],
  ['Cf', 'Format'],
  ['Cs', 'Surrogate'],
  ['Co', 'Private_Use'],
  ['Cn', 'Unassigned'],
];

const BINARY_NAMES: readonly (readonly string[])[] = [
  ['Any'],
  ['ASCII'],
  ['Assigned'],
  ['ASCII_Hex_Digit', 'AHex'],
  ['Alphabetic', 'Alpha'],
  ['Bidi_Control', 'Bidi_C'],
  ['Bidi_Mirrored', 'Bidi_M'],
  ['Case_Ignorable', 'CI'],
  ['Cased'],
  ['Changes_When_Casefolded', 'CWCF'],
  ['Changes_When_Casemapped', 'CWCM'],
  ['Changes_When_Lowercased', 'CWL'],
  ['Changes_When_NFKC_Casefolded', 'CWKCF'],
  ['Changes_When_Titlecased', 'CWT'],
  ['Changes_When_Uppercased', 'CWU'],
  ['Dash'],
  ['Default_Ignorable_Code_Point', 'DI'],
  ['Deprecated', 'Dep'],
  ['Diacritic', 'Dia'],
  ['Emoji'],
  ['Emoji_Modifier', 'EMod'],
  ['Emoji_Modifier_Base', 'EBase'],
  ['Emoji_Presentation', 'EPres'],
  ['Extender', 'Ext'],
  ['Grapheme_Base', 'Gr_Base'],
  ['Grapheme_Extend', 'Gr_Ext'],
  ['Hex_Digit', 'Hex'],
  ['IDS_Binary_Operator', 'IDSB'],
  ['IDS_Trinary_Operator', 'IDST'],
  ['ID_Continue', 'IDC'],
  ['ID_Start', 'IDS'],
  ['Ideographic', 'Ideo'],
  ['Join_Control', 'Join_C'],
  ['Logical_Order_Exception', 'LOE'],
  ['Lowercase', 'Lower'],
  ['Math'],
  ['Noncharacter_Code_Point', 'NChar'],
  ['Pattern_Syntax', 'Pat_Syn'],
  ['Pattern_White_Space', 'Pat_WS'],
  ['Quotation_Mark', 'QMark'],
  ['Radical'],
  ['Sentence_Terminal', 'STerm'],
  ['Soft_Dotted', 'SD'],
  ['Terminal_Punctuation', 'Term'],
  ['Unified_Ideograph', 'UIdeo'],
  ['Uppercase', 'Upper'],
  ['Variation_Selector', 'VS'],
  ['White_Space', 'space'],
  ['XID_Continue', 'XIDC'],
  ['XID_Start', 'XIDS'],
];

function canonicalNames(groups: readonly (readonly string[])[]): ReadonlyMap<string, string> {
  const names = new Map<string, string>();
  for (const group of groups) {
    const canonical = group[0] as string;
    for (const name of group) names.set(name, canonical);
  }
  return names;
}

let categories: ReadonlyMap<string, string> | undefined;
let binaries: ReadonlyMap<string, string> | undefined;
const matchers = new Map<string, RegExp | null>();

function propertySource(text: string): string | null {
  categories ??= canonicalNames(CATEGORY_NAMES);
  binaries ??= canonicalNames(BINARY_NAMES);
  const parts = text.split('=');
  if (parts.length === 1) {
    const category = categories.get(text);
    if (category !== undefined) return `gc=${category}`;
    return binaries.get(text) ?? null;
  }
  if (parts.length === 2 && (parts[0] === 'General_Category' || parts[0] === 'gc')) {
    const category = categories.get(parts[1] as string);
    return category === undefined ? null : `gc=${category}`;
  }
  return null;
}

export function lookupProperty(text: string): RegExp | null {
  const source = propertySource(text);
  if (source === null) return null;
  let matcher = matchers.get(source);
  if (matcher === undefined) {
    try {
      matcher = new RegExp(`^\\p{${source}}$`, 'u');
    } catch {
      matcher = null;
    }
    matchers.set(source, matcher);
  }
  return matcher;
}

export function hasProperty(name: string, value: number): boolean {
  return lookupProperty(name)?.test(String.fromCodePoint(value)) === true;
}

export function propertyNames(): readonly string[] {
  return [...CATEGORY_NAMES, ...BINARY_NAMES].flat();
}
