enum RegexProperties {
    static func lookup(_ text: String) -> UnicodeProperty? {
        let parts = text.split(separator: "=", omittingEmptySubsequences: false).map(String.init)
        switch parts.count {
        case 1:
            if let categories = categories[parts[0]] {
                return .categories(categories)
            }
            return binary[parts[0]]
        case 2 where parts[0] == "General_Category" || parts[0] == "gc":
            return categories[parts[1]].map { .categories($0) }
        default:
            return nil
        }
    }

    private static let letters: Set<Unicode.GeneralCategory> = [
        .uppercaseLetter, .lowercaseLetter, .titlecaseLetter, .modifierLetter, .otherLetter,
    ]
    private static let marks: Set<Unicode.GeneralCategory> = [.nonspacingMark, .spacingMark, .enclosingMark]
    private static let numbers: Set<Unicode.GeneralCategory> = [.decimalNumber, .letterNumber, .otherNumber]
    private static let punctuation: Set<Unicode.GeneralCategory> = [
        .connectorPunctuation, .dashPunctuation, .openPunctuation, .closePunctuation, .initialPunctuation,
        .finalPunctuation, .otherPunctuation,
    ]
    private static let symbols: Set<Unicode.GeneralCategory> = [
        .mathSymbol, .currencySymbol, .modifierSymbol, .otherSymbol,
    ]
    private static let separators: Set<Unicode.GeneralCategory> = [
        .spaceSeparator, .lineSeparator, .paragraphSeparator,
    ]
    private static let others: Set<Unicode.GeneralCategory> = [
        .control, .format, .surrogate, .privateUse, .unassigned,
    ]

    private static let categoryNames: [([String], Set<Unicode.GeneralCategory>)] = [
        (["L", "Letter"], letters),
        (["LC", "Cased_Letter"], [.uppercaseLetter, .lowercaseLetter, .titlecaseLetter]),
        (["Lu", "Uppercase_Letter"], [.uppercaseLetter]),
        (["Ll", "Lowercase_Letter"], [.lowercaseLetter]),
        (["Lt", "Titlecase_Letter"], [.titlecaseLetter]),
        (["Lm", "Modifier_Letter"], [.modifierLetter]),
        (["Lo", "Other_Letter"], [.otherLetter]),
        (["M", "Mark", "Combining_Mark"], marks),
        (["Mn", "Nonspacing_Mark"], [.nonspacingMark]),
        (["Mc", "Spacing_Mark"], [.spacingMark]),
        (["Me", "Enclosing_Mark"], [.enclosingMark]),
        (["N", "Number"], numbers),
        (["Nd", "Decimal_Number", "digit"], [.decimalNumber]),
        (["Nl", "Letter_Number"], [.letterNumber]),
        (["No", "Other_Number"], [.otherNumber]),
        (["P", "Punctuation", "punct"], punctuation),
        (["Pc", "Connector_Punctuation"], [.connectorPunctuation]),
        (["Pd", "Dash_Punctuation"], [.dashPunctuation]),
        (["Ps", "Open_Punctuation"], [.openPunctuation]),
        (["Pe", "Close_Punctuation"], [.closePunctuation]),
        (["Pi", "Initial_Punctuation"], [.initialPunctuation]),
        (["Pf", "Final_Punctuation"], [.finalPunctuation]),
        (["Po", "Other_Punctuation"], [.otherPunctuation]),
        (["S", "Symbol"], symbols),
        (["Sm", "Math_Symbol"], [.mathSymbol]),
        (["Sc", "Currency_Symbol"], [.currencySymbol]),
        (["Sk", "Modifier_Symbol"], [.modifierSymbol]),
        (["So", "Other_Symbol"], [.otherSymbol]),
        (["Z", "Separator"], separators),
        (["Zs", "Space_Separator"], [.spaceSeparator]),
        (["Zl", "Line_Separator"], [.lineSeparator]),
        (["Zp", "Paragraph_Separator"], [.paragraphSeparator]),
        (["C", "Other"], others),
        (["Cc", "Control", "cntrl"], [.control]),
        (["Cf", "Format"], [.format]),
        (["Cs", "Surrogate"], [.surrogate]),
        (["Co", "Private_Use"], [.privateUse]),
        (["Cn", "Unassigned"], [.unassigned]),
    ]

    private static let categories: [String: Set<Unicode.GeneralCategory>] = Dictionary(
        uniqueKeysWithValues: categoryNames.flatMap { names, set in names.map { ($0, set) } },
    )

    private static let binaryNames: [([String], UnicodeProperty)] = [
        (["Any"], .anyScalar),
        (["ASCII"], .ascii),
        (["Assigned"], .assigned),
        (["ASCII_Hex_Digit", "AHex"], .binary(\.isASCIIHexDigit)),
        (["Alphabetic", "Alpha"], .binary(\.isAlphabetic)),
        (["Bidi_Control", "Bidi_C"], .binary(\.isBidiControl)),
        (["Bidi_Mirrored", "Bidi_M"], .binary(\.isBidiMirrored)),
        (["Case_Ignorable", "CI"], .binary(\.isCaseIgnorable)),
        (["Cased"], .binary(\.isCased)),
        (["Changes_When_Casefolded", "CWCF"], .binary(\.changesWhenCaseFolded)),
        (["Changes_When_Casemapped", "CWCM"], .binary(\.changesWhenCaseMapped)),
        (["Changes_When_Lowercased", "CWL"], .binary(\.changesWhenLowercased)),
        (["Changes_When_NFKC_Casefolded", "CWKCF"], .binary(\.changesWhenNFKCCaseFolded)),
        (["Changes_When_Titlecased", "CWT"], .binary(\.changesWhenTitlecased)),
        (["Changes_When_Uppercased", "CWU"], .binary(\.changesWhenUppercased)),
        (["Dash"], .binary(\.isDash)),
        (["Default_Ignorable_Code_Point", "DI"], .binary(\.isDefaultIgnorableCodePoint)),
        (["Deprecated", "Dep"], .binary(\.isDeprecated)),
        (["Diacritic", "Dia"], .binary(\.isDiacritic)),
        (["Emoji"], .binary(\.isEmoji)),
        (["Emoji_Modifier", "EMod"], .binary(\.isEmojiModifier)),
        (["Emoji_Modifier_Base", "EBase"], .binary(\.isEmojiModifierBase)),
        (["Emoji_Presentation", "EPres"], .binary(\.isEmojiPresentation)),
        (["Extender", "Ext"], .binary(\.isExtender)),
        (["Grapheme_Base", "Gr_Base"], .binary(\.isGraphemeBase)),
        (["Grapheme_Extend", "Gr_Ext"], .binary(\.isGraphemeExtend)),
        (["Hex_Digit", "Hex"], .binary(\.isHexDigit)),
        (["IDS_Binary_Operator", "IDSB"], .binary(\.isIDSBinaryOperator)),
        (["IDS_Trinary_Operator", "IDST"], .binary(\.isIDSTrinaryOperator)),
        (["ID_Continue", "IDC"], .binary(\.isIDContinue)),
        (["ID_Start", "IDS"], .binary(\.isIDStart)),
        (["Ideographic", "Ideo"], .binary(\.isIdeographic)),
        (["Join_Control", "Join_C"], .binary(\.isJoinControl)),
        (["Logical_Order_Exception", "LOE"], .binary(\.isLogicalOrderException)),
        (["Lowercase", "Lower"], .binary(\.isLowercase)),
        (["Math"], .binary(\.isMath)),
        (["Noncharacter_Code_Point", "NChar"], .binary(\.isNoncharacterCodePoint)),
        (["Pattern_Syntax", "Pat_Syn"], .binary(\.isPatternSyntax)),
        (["Pattern_White_Space", "Pat_WS"], .binary(\.isPatternWhitespace)),
        (["Quotation_Mark", "QMark"], .binary(\.isQuotationMark)),
        (["Radical"], .binary(\.isRadical)),
        (["Sentence_Terminal", "STerm"], .binary(\.isSentenceTerminal)),
        (["Soft_Dotted", "SD"], .binary(\.isSoftDotted)),
        (["Terminal_Punctuation", "Term"], .binary(\.isTerminalPunctuation)),
        (["Unified_Ideograph", "UIdeo"], .binary(\.isUnifiedIdeograph)),
        (["Uppercase", "Upper"], .binary(\.isUppercase)),
        (["Variation_Selector", "VS"], .binary(\.isVariationSelector)),
        (["White_Space", "space"], .binary(\.isWhitespace)),
        (["XID_Continue", "XIDC"], .binary(\.isXIDContinue)),
        (["XID_Start", "XIDS"], .binary(\.isXIDStart)),
    ]

    private static let binary: [String: UnicodeProperty] = Dictionary(
        uniqueKeysWithValues: binaryNames.flatMap { names, property in names.map { ($0, property) } },
    )
}
