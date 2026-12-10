struct RegexParser {
    static let maxDepth = 64
    static let maxNodes = 65536
    static let maxCount = Int(Int32.max)

    private let scalars: [UInt32]
    private var index = 0
    private var depth = 0
    private var nodes = 0
    private var largestBackreference = 0
    private var namedReferences: [ExactString] = []
    private(set) var captureCount = 0
    private(set) var names: [ExactString: Int] = [:]

    init(_ pattern: String) {
        scalars = pattern.unicodeScalars.map(\.value)
    }

    mutating func parse() throws -> RegexNode {
        let node = try parseDisjunction()
        guard index == scalars.count,
              largestBackreference <= captureCount,
              namedReferences.allSatisfy({ names[$0] != nil })
        else {
            throw Self.invalid
        }
        return node
    }

    static var invalid: CamlockError {
        CamlockError(.invalidSchema)
    }

    private var peek: UInt32? {
        index < scalars.count ? scalars[index] : nil
    }

    private func peek(_ offset: Int) -> UInt32? {
        index + offset < scalars.count ? scalars[index + offset] : nil
    }

    private mutating func next() throws -> UInt32 {
        guard let value = peek else {
            throw Self.invalid
        }
        index += 1
        return value
    }

    private mutating func eat(_ character: Character) -> Bool {
        guard peek == character.unicodeScalars.first?.value else {
            return false
        }
        index += 1
        return true
    }

    private mutating func expect(_ character: Character) throws {
        guard eat(character) else {
            throw Self.invalid
        }
    }

    private mutating func counted(_ node: RegexNode) throws -> RegexNode {
        nodes += 1
        guard nodes <= Self.maxNodes else {
            throw Self.invalid
        }
        return node
    }

    private mutating func parseDisjunction() throws -> RegexNode {
        depth += 1
        defer { depth -= 1 }
        guard depth <= Self.maxDepth else {
            throw Self.invalid
        }
        var alternatives = try [parseAlternative()]
        while eat("|") {
            try alternatives.append(parseAlternative())
        }
        return alternatives.count == 1 ? alternatives[0] : try counted(.alternation(alternatives))
    }

    private mutating func parseAlternative() throws -> RegexNode {
        var terms: [RegexNode] = []
        while let value = peek, value != ascii("|"), value != ascii(")") {
            try terms.append(parseTerm())
        }
        switch terms.count {
        case 0: return .empty
        case 1: return terms[0]
        default: return try counted(.sequence(terms))
        }
    }

    private mutating func parseTerm() throws -> RegexNode {
        let capturesBefore = captureCount
        let atom = try parseAtom()
        guard let quantifier = try parseQuantifier() else {
            return atom
        }
        if case .anchor = atom {
            throw Self.invalid
        }
        if case .lookaround = atom {
            throw Self.invalid
        }
        let greedy = !eat("?")
        return try counted(.quantified(RegexQuantified(
            body: atom, min: quantifier.min, max: quantifier.max, greedy: greedy,
            captures: capturesBefore ..< captureCount,
        )))
    }

    private mutating func parseQuantifier() throws -> (min: Int, max: Int?)? {
        if eat("*") {
            return (0, nil)
        }
        if eat("+") {
            return (1, nil)
        }
        if eat("?") {
            return (0, 1)
        }
        guard peek == ascii("{"), let braces = scanBraces() else {
            return nil
        }
        index = braces.end
        if let max = braces.max, max < braces.min {
            throw Self.invalid
        }
        return (braces.min, braces.max)
    }

    private func scanBraces() -> (min: Int, max: Int?, end: Int)? {
        var cursor = index + 1
        guard let min = scanNumber(&cursor) else {
            return nil
        }
        var max: Int? = min
        if cursor < scalars.count, scalars[cursor] == ascii(",") {
            cursor += 1
            max = scanNumber(&cursor)
        }
        guard cursor < scalars.count, scalars[cursor] == ascii("}") else {
            return nil
        }
        return (min, max, cursor + 1)
    }

    private func scanNumber(_ cursor: inout Int) -> Int? {
        let start = cursor
        var value = 0
        while cursor < scalars.count, let digit = decimalDigit(scalars[cursor]) {
            value = Swift.min(Self.maxCount, value * 10 + digit)
            cursor += 1
        }
        return cursor > start ? value : nil
    }

    private mutating func parseAtom() throws -> RegexNode {
        let value = try next()
        switch value {
        case ascii("."): return .any
        case ascii("^"): return .anchor(.start)
        case ascii("$"): return .anchor(.end)
        case ascii("("): return try parseGroup()
        case ascii("["): return try counted(.set(parseClass()))
        case ascii("\\"): return try parseAtomEscape()
        case ascii("*"), ascii("+"), ascii("?"): throw Self.invalid
        case ascii("{"):
            index -= 1
            guard scanBraces() == nil else {
                throw Self.invalid
            }
            index += 1
            return try counted(.scalar(value))
        default: return try counted(.scalar(value))
        }
    }

    private mutating func parseGroup() throws -> RegexNode {
        guard eat("?") else {
            return try parseCapture()
        }
        if eat(":") {
            return try closeGroup(parseDisjunction())
        }
        if eat("=") || eat("!") {
            let negated = scalars[index - 1] == ascii("!")
            return try counted(.lookaround(closeGroup(parseDisjunction()), ahead: true, negated: negated))
        }
        try expect("<")
        if eat("=") || eat("!") {
            let negated = scalars[index - 1] == ascii("!")
            return try counted(.lookaround(closeGroup(parseDisjunction()), ahead: false, negated: negated))
        }
        let name = try parseGroupName()
        guard names[name] == nil else {
            throw Self.invalid
        }
        names[name] = captureCount + 1
        return try parseCapture()
    }

    private mutating func parseCapture() throws -> RegexNode {
        captureCount += 1
        let capture = captureCount
        return try counted(.capture(closeGroup(parseDisjunction()), index: capture))
    }

    private mutating func closeGroup(_ node: RegexNode) throws -> RegexNode {
        try expect(")")
        return node
    }

    private mutating func parseGroupName() throws -> ExactString {
        var name = String.UnicodeScalarView()
        while let value = peek, value != ascii(">") {
            index += 1
            guard let scalar = Unicode.Scalar(value), isGroupNameScalar(scalar, first: name.isEmpty) else {
                throw Self.invalid
            }
            name.append(scalar)
        }
        try expect(">")
        guard !name.isEmpty else {
            throw Self.invalid
        }
        return ExactString(String(name))
    }

    private func isGroupNameScalar(_ scalar: Unicode.Scalar, first: Bool) -> Bool {
        if scalar == "$" || scalar == "_" {
            return true
        }
        return first ? scalar.properties.isIDStart : scalar.properties.isIDContinue || scalar.value == 0x200C
            || scalar.value == 0x200D
    }

    private mutating func parseAtomEscape() throws -> RegexNode {
        let value = try next()
        switch value {
        case ascii("b"): return .anchor(.wordBoundary)
        case ascii("B"): return .anchor(.notWordBoundary)
        case ascii("1") ... ascii("9"):
            index -= 1
            var cursor = index
            let number = scanNumber(&cursor) ?? 0
            index = cursor
            largestBackreference = Swift.max(largestBackreference, number)
            return try counted(.backreference(number))
        case ascii("k"):
            try expect("<")
            let name = try parseGroupName()
            namedReferences.append(name)
            return try counted(.namedBackreference(name))
        default:
            index -= 1
            if let set = try parseSetEscape() {
                return try counted(.set(set))
            }
            return try counted(.scalar(parseCharacterEscape()))
        }
    }

    private mutating func parseSetEscape() throws -> ScalarSet? {
        guard let value = peek else {
            throw Self.invalid
        }
        if let ranges = Self.shorthands[value] {
            index += 1
            return ScalarSet(ranges: ranges)
        }
        guard value == ascii("p") || value == ascii("P") else {
            return nil
        }
        index += 1
        return try ScalarSet(properties: [PropertyTest(property: parseProperty(), negated: value == ascii("P"))])
    }

    private mutating func parseProperty() throws -> UnicodeProperty {
        try expect("{")
        var name = String.UnicodeScalarView()
        while let value = peek, value != ascii("}") {
            index += 1
            guard let scalar = Unicode.Scalar(value), scalar.isASCII,
                  scalar.properties.isAlphabetic || decimalDigit(value) != nil || scalar == "_" || scalar == "="
            else {
                throw Self.invalid
            }
            name.append(scalar)
        }
        try expect("}")
        guard let property = RegexProperties.lookup(String(name)) else {
            throw Self.invalid
        }
        return property
    }

    private static let shorthands: [UInt32: [ClosedRange<UInt32>]] = [
        ascii("d"): ScalarSet.digits, ascii("D"): ScalarSet.complement(ScalarSet.digits),
        ascii("w"): ScalarSet.word, ascii("W"): ScalarSet.complement(ScalarSet.word),
        ascii("s"): ScalarSet.space, ascii("S"): ScalarSet.complement(ScalarSet.space),
    ]

    private static let controlEscapes: [UInt32: UInt32] = [
        ascii("t"): 0x09, ascii("n"): 0x0A, ascii("v"): 0x0B, ascii("f"): 0x0C, ascii("r"): 0x0D,
    ]

    private mutating func parseCharacterEscape() throws -> UInt32 {
        let value = try next()
        if let control = Self.controlEscapes[value] {
            return control
        }
        switch value {
        case ascii("0"):
            guard peek.flatMap(decimalDigit) == nil else {
                throw Self.invalid
            }
            return 0
        case ascii("x"): return try parseHex(count: 2)
        case ascii("u"): return try parseUnicodeEscape()
        case ascii("c"):
            let letter = try next()
            guard isASCIILetter(letter) else {
                throw Self.invalid
            }
            return letter % 32
        default:
            guard !isASCIILetter(value), decimalDigit(value) == nil else {
                throw Self.invalid
            }
            return value
        }
    }

    private mutating func parseUnicodeEscape() throws -> UInt32 {
        if eat("{") {
            var value: UInt32 = 0
            var digits = 0
            while let digit = peek.flatMap(hexDigit) {
                index += 1
                digits += 1
                value = value * 16 + digit
                guard value <= ScalarSet.maxScalar else {
                    throw Self.invalid
                }
            }
            guard digits > 0 else {
                throw Self.invalid
            }
            try expect("}")
            return value
        }
        let lead = try parseHex(count: 4)
        guard (0xD800 ... 0xDBFF).contains(lead), peek == ascii("\\"), peek(1) == ascii("u") else {
            return lead
        }
        let saved = index
        index += 2
        if let trail = try? parseHex(count: 4), (0xDC00 ... 0xDFFF).contains(trail) {
            return 0x10000 + ((lead - 0xD800) << 10) + (trail - 0xDC00)
        }
        index = saved
        return lead
    }

    private mutating func parseHex(count: Int) throws -> UInt32 {
        var value: UInt32 = 0
        for _ in 0 ..< count {
            guard let digit = peek.flatMap(hexDigit) else {
                throw Self.invalid
            }
            index += 1
            value = value * 16 + digit
        }
        return value
    }

    private mutating func parseClass() throws -> ScalarSet {
        let negated = eat("^")
        var ranges: [ClosedRange<UInt32>] = []
        var properties: [PropertyTest] = []
        while !eat("]") {
            _ = try counted(.empty)
            let first = try parseClassAtom()
            guard peek == ascii("-"), let after = peek(1), after != ascii("]") else {
                switch first {
                case let .scalar(value): ranges.append(value ... value)
                case let .set(set):
                    ranges += set.ranges
                    properties += set.properties
                }
                continue
            }
            index += 1
            let second = try parseClassAtom()
            guard let low = first.single, let high = second.single, low <= high else {
                throw Self.invalid
            }
            ranges.append(low ... high)
        }
        return ScalarSet(ranges: ranges, properties: properties, negated: negated)
    }

    private mutating func parseClassAtom() throws -> ClassAtom {
        let value = try next()
        guard value == ascii("\\") else {
            return .scalar(value)
        }
        guard let escaped = peek else {
            throw Self.invalid
        }
        switch escaped {
        case ascii("b"):
            index += 1
            return .scalar(0x08)
        case ascii("-"):
            index += 1
            return .scalar(escaped)
        default:
            if let set = try parseSetEscape() {
                return .set(set)
            }
            return try .scalar(parseCharacterEscape())
        }
    }
}

private enum ClassAtom {
    case scalar(UInt32)
    case set(ScalarSet)

    var single: UInt32? {
        if case let .scalar(value) = self {
            return value
        }
        return nil
    }
}

private func ascii(_ character: Character) -> UInt32 {
    character.unicodeScalars.first?.value ?? 0
}

private func decimalDigit(_ value: UInt32) -> Int? {
    (0x30 ... 0x39).contains(value) ? Int(value - 0x30) : nil
}

private func hexDigit(_ value: UInt32) -> UInt32? {
    switch value {
    case 0x30 ... 0x39: value - 0x30
    case 0x41 ... 0x46: value - 0x37
    case 0x61 ... 0x66: value - 0x57
    default: nil
    }
}

private func isASCIILetter(_ value: UInt32) -> Bool {
    (0x41 ... 0x5A).contains(value) || (0x61 ... 0x7A).contains(value)
}
