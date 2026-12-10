import Foundation

enum JSONFloatMode: Sendable, Hashable {
    case finite
    case overflowToInfinity
}

enum JSONCodecError: Error, Sendable, Hashable {
    case encoding
    case syntax
    case duplicateKey
    case depth
    case integerTooLong
    case nonFinite
}

enum JSONCodec {
    static let maximumDepth = 1000
    static let maximumIntegerDigits = 4300

    static func decode(_ data: Data, floatMode: JSONFloatMode = .finite) throws -> JSONValue {
        var parser = try JSONParser(bytes: utf8Bytes(Array(data)), floatMode: floatMode)
        return try parser.parseDocument()
    }

    static func decode(text: String, floatMode: JSONFloatMode = .finite) throws -> JSONValue {
        guard text.unicodeScalars.first != "\u{FEFF}" else {
            throw JSONCodecError.syntax
        }
        var parser = JSONParser(bytes: Array(text.utf8), floatMode: floatMode)
        return try parser.parseDocument()
    }

    static func readObject(_ data: Data, floatMode: JSONFloatMode = .finite) -> JSONObject? {
        (try? decode(data, floatMode: floatMode))?.objectValue
    }

    static func readObject(text: String, floatMode: JSONFloatMode = .finite) -> JSONObject? {
        (try? decode(text: text, floatMode: floatMode))?.objectValue
    }

    static func encodeValue(_ value: JSONValue) throws -> Data {
        var writer = JSONWriter()
        try writer.write(value)
        return Data(writer.output)
    }

    static func encodeObject(_ object: JSONObject) throws -> Data {
        try encodeValue(.object(object))
    }

    static func isNumberLexeme(_ lexeme: String) -> Bool {
        var parser = JSONParser(bytes: Array(lexeme.utf8), floatMode: .overflowToInfinity)
        guard (try? parser.parseNumber()) != nil else {
            return false
        }
        return parser.position == parser.bytes.count
    }
}

private enum TextEncoding {
    case utf8
    case utf16(bigEndian: Bool)
    case utf32(bigEndian: Bool)
}

private func utf8Bytes(_ bytes: [UInt8]) throws -> [UInt8] {
    let (encoding, bomLength) = detectEncoding(bytes)
    let body = bytes.dropFirst(bomLength)
    switch encoding {
    case .utf8:
        guard isValidUTF8(body) else {
            throw JSONCodecError.encoding
        }
        return Array(body)
    case let .utf16(bigEndian):
        return try transcodeUTF16(Array(body), bigEndian: bigEndian)
    case let .utf32(bigEndian):
        return try transcodeUTF32(Array(body), bigEndian: bigEndian)
    }
}

private func detectEncoding(_ bytes: [UInt8]) -> (TextEncoding, Int) {
    if bytes.starts(with: [0x00, 0x00, 0xFE, 0xFF]) {
        return (.utf32(bigEndian: true), 4)
    }
    if bytes.starts(with: [0xFF, 0xFE, 0x00, 0x00]) {
        return (.utf32(bigEndian: false), 4)
    }
    if bytes.starts(with: [0xFE, 0xFF]) {
        return (.utf16(bigEndian: true), 2)
    }
    if bytes.starts(with: [0xFF, 0xFE]) {
        return (.utf16(bigEndian: false), 2)
    }
    if bytes.starts(with: [0xEF, 0xBB, 0xBF]) {
        return (.utf8, 3)
    }
    if bytes.count >= 4 {
        if bytes[0] == 0 {
            return (bytes[1] == 0 ? .utf32(bigEndian: true) : .utf16(bigEndian: true), 0)
        }
        if bytes[1] == 0 {
            return (bytes[2] != 0 || bytes[3] != 0 ? .utf16(bigEndian: false) : .utf32(bigEndian: false), 0)
        }
    } else if bytes.count == 2 {
        if bytes[0] == 0 {
            return (.utf16(bigEndian: true), 0)
        }
        if bytes[1] == 0 {
            return (.utf16(bigEndian: false), 0)
        }
    }
    return (.utf8, 0)
}

private func isValidUTF8(_ bytes: some Sequence<UInt8>) -> Bool {
    var iterator = bytes.makeIterator()
    var decoder = UTF8()
    while true {
        switch decoder.decode(&iterator) {
        case .scalarValue:
            continue
        case .emptyInput:
            return true
        case .error:
            return false
        }
    }
}

private func transcodeUTF16(_ bytes: [UInt8], bigEndian: Bool) throws -> [UInt8] {
    guard bytes.count.isMultiple(of: 2) else {
        throw JSONCodecError.encoding
    }
    let units = stride(from: 0, to: bytes.count, by: 2).map { offset in
        let first = UInt16(bytes[offset])
        let second = UInt16(bytes[offset + 1])
        return bigEndian ? first << 8 | second : second << 8 | first
    }
    var iterator = units.makeIterator()
    var decoder = UTF16()
    var output: [UInt8] = []
    output.reserveCapacity(units.count)
    while true {
        switch decoder.decode(&iterator) {
        case let .scalarValue(scalar):
            UTF8.encode(scalar) { output.append($0) }
        case .emptyInput:
            return output
        case .error:
            throw JSONCodecError.encoding
        }
    }
}

private func transcodeUTF32(_ bytes: [UInt8], bigEndian: Bool) throws -> [UInt8] {
    guard bytes.count.isMultiple(of: 4) else {
        throw JSONCodecError.encoding
    }
    var output: [UInt8] = []
    output.reserveCapacity(bytes.count / 4)
    for offset in stride(from: 0, to: bytes.count, by: 4) {
        let group = bytes[offset ..< offset + 4]
        let ordered = bigEndian ? Array(group) : group.reversed()
        let value = ordered.reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        guard let scalar = Unicode.Scalar(value) else {
            throw JSONCodecError.encoding
        }
        UTF8.encode(scalar) { output.append($0) }
    }
    return output
}

private func asciiString(_ bytes: ArraySlice<UInt8>) throws -> String {
    guard let text = String(bytes: bytes, encoding: .ascii) else {
        throw JSONCodecError.syntax
    }
    return text
}

private enum Byte {
    static let quote = UInt8(ascii: "\"")
    static let backslash = UInt8(ascii: "\\")
    static let slash = UInt8(ascii: "/")
    static let comma = UInt8(ascii: ",")
    static let colon = UInt8(ascii: ":")
    static let openBracket = UInt8(ascii: "[")
    static let closeBracket = UInt8(ascii: "]")
    static let openBrace = UInt8(ascii: "{")
    static let closeBrace = UInt8(ascii: "}")
    static let minus = UInt8(ascii: "-")
    static let plus = UInt8(ascii: "+")
    static let dot = UInt8(ascii: ".")
    static let zero = UInt8(ascii: "0")
    static let nine = UInt8(ascii: "9")
    static let lowerE = UInt8(ascii: "e")
    static let upperE = UInt8(ascii: "E")

    static func isDigit(_ byte: UInt8?) -> Bool {
        byte.map { $0 >= zero && $0 <= nine } ?? false
    }
}

private struct JSONParser {
    private struct Frame {
        let isObject: Bool
        var items: [JSONValue] = []
        var entries: [JSONObject.Entry] = []
        var index: [ExactString: Int] = [:]
        var key = ""

        mutating func append(_ value: JSONValue) throws {
            guard isObject else {
                items.append(value)
                return
            }
            let exactKey = ExactString(key)
            guard index[exactKey] == nil else {
                throw JSONCodecError.duplicateKey
            }
            index[exactKey] = entries.count
            entries.append(JSONObject.Entry(key: key, value: value))
        }

        func finish() -> JSONValue {
            isObject ? .object(JSONObject(entries: entries, index: index)) : .array(items)
        }
    }

    private enum Opened {
        case frame(Frame)
        case value(JSONValue)
    }

    let bytes: [UInt8]
    let floatMode: JSONFloatMode
    var position = 0

    private var peek: UInt8? {
        position < bytes.count ? bytes[position] : nil
    }

    mutating func parseDocument() throws -> JSONValue {
        skipWhitespace()
        let value = try parseValue()
        skipWhitespace()
        guard position == bytes.count else {
            throw JSONCodecError.syntax
        }
        return value
    }

    private mutating func skipWhitespace() {
        while let byte = peek, byte == 0x20 || byte == 0x09 || byte == 0x0A || byte == 0x0D {
            position += 1
        }
    }

    private mutating func expect(_ byte: UInt8) throws {
        guard peek == byte else {
            throw JSONCodecError.syntax
        }
        position += 1
    }

    private mutating func parseValue() throws -> JSONValue {
        var frames: [Frame] = []
        reading: while true {
            var value: JSONValue
            switch try open(depth: frames.count) {
            case let .frame(frame)?:
                frames.append(frame)
                continue reading
            case let .value(empty)?:
                value = empty
            case nil:
                value = try parseScalar()
            }
            while var frame = frames.popLast() {
                try frame.append(value)
                skipWhitespace()
                if peek == Byte.comma {
                    position += 1
                    skipWhitespace()
                    if frame.isObject {
                        frame.key = try parseKey()
                    }
                    frames.append(frame)
                    continue reading
                }
                try expect(frame.isObject ? Byte.closeBrace : Byte.closeBracket)
                value = frame.finish()
            }
            return value
        }
    }

    private mutating func open(depth: Int) throws -> Opened? {
        guard let byte = peek, byte == Byte.openBracket || byte == Byte.openBrace else {
            return nil
        }
        guard depth < JSONCodec.maximumDepth else {
            throw JSONCodecError.depth
        }
        position += 1
        skipWhitespace()
        let isObject = byte == Byte.openBrace
        let close = isObject ? Byte.closeBrace : Byte.closeBracket
        if peek == close {
            position += 1
            return .value(isObject ? .object([:]) : .array([]))
        }
        return try .frame(Frame(isObject: isObject, key: isObject ? parseKey() : ""))
    }

    private mutating func parseKey() throws -> String {
        guard peek == Byte.quote else {
            throw JSONCodecError.syntax
        }
        let key = try parseString()
        skipWhitespace()
        try expect(Byte.colon)
        skipWhitespace()
        return key
    }

    private mutating func parseScalar() throws -> JSONValue {
        switch peek {
        case Byte.quote:
            return try .string(parseString())
        case UInt8(ascii: "t"):
            try parseLiteral("true")
            return .bool(true)
        case UInt8(ascii: "f"):
            try parseLiteral("false")
            return .bool(false)
        case UInt8(ascii: "n"):
            try parseLiteral("null")
            return .null
        case UInt8(ascii: "N"), UInt8(ascii: "I"):
            throw JSONCodecError.nonFinite
        default:
            if peek == Byte.minus, position + 1 < bytes.count, bytes[position + 1] == UInt8(ascii: "I") {
                throw JSONCodecError.nonFinite
            }
            return try .number(parseNumber())
        }
    }

    private mutating func parseLiteral(_ literal: String) throws {
        let expected = Array(literal.utf8)
        guard bytes[position...].starts(with: expected) else {
            throw JSONCodecError.syntax
        }
        position += expected.count
    }

    mutating func parseNumber() throws -> JSONNumber {
        let start = position
        if peek == Byte.minus {
            position += 1
        }
        let integerStart = position
        if peek == Byte.zero {
            position += 1
        } else {
            guard Byte.isDigit(peek) else { throw JSONCodecError.syntax }
            skipDigits()
        }
        let integerDigits = position - integerStart
        var isInteger = true
        if peek == Byte.dot {
            isInteger = false
            position += 1
            try requireDigits()
        }
        if peek == Byte.lowerE || peek == Byte.upperE {
            isInteger = false
            position += 1
            if peek == Byte.plus || peek == Byte.minus {
                position += 1
            }
            try requireDigits()
        }
        return try makeNumber(start: start, isInteger: isInteger, integerDigits: integerDigits)
    }

    private mutating func skipDigits() {
        while Byte.isDigit(peek) {
            position += 1
        }
    }

    private mutating func requireDigits() throws {
        guard Byte.isDigit(peek) else {
            throw JSONCodecError.syntax
        }
        skipDigits()
    }

    private func makeNumber(start: Int, isInteger: Bool, integerDigits: Int) throws -> JSONNumber {
        if isInteger, integerDigits > JSONCodec.maximumIntegerDigits {
            throw JSONCodecError.integerTooLong
        }
        let lexeme = try asciiString(bytes[start ..< position])
        guard let value = Double(lexeme) else {
            throw JSONCodecError.syntax
        }
        if !isInteger, floatMode == .finite, !value.isFinite {
            throw JSONCodecError.nonFinite
        }
        return JSONNumber(lexeme: lexeme, doubleValue: value, isIntegerLexeme: isInteger)
    }

    private mutating func parseString() throws -> String {
        position += 1
        var buffer: [UInt8] = []
        while true {
            guard let byte = peek else {
                throw JSONCodecError.syntax
            }
            position += 1
            switch byte {
            case Byte.quote:
                guard String(bytes: buffer, encoding: .utf8) != nil else {
                    throw JSONCodecError.encoding
                }
                return String(decoding: buffer, as: UTF8.self)
            case Byte.backslash:
                try parseEscape(into: &buffer)
            case 0x00 ..< 0x20:
                throw JSONCodecError.syntax
            default:
                buffer.append(byte)
            }
        }
    }

    private mutating func parseEscape(into buffer: inout [UInt8]) throws {
        guard let byte = peek else {
            throw JSONCodecError.syntax
        }
        position += 1
        let simple: [UInt8: UInt8] = [
            Byte.quote: Byte.quote, Byte.backslash: Byte.backslash, Byte.slash: Byte.slash,
            UInt8(ascii: "b"): 0x08, UInt8(ascii: "f"): 0x0C, UInt8(ascii: "n"): 0x0A,
            UInt8(ascii: "r"): 0x0D, UInt8(ascii: "t"): 0x09,
        ]
        if let replacement = simple[byte] {
            buffer.append(replacement)
            return
        }
        guard byte == UInt8(ascii: "u") else {
            throw JSONCodecError.syntax
        }
        let scalar = try parseUnicodeEscape()
        UTF8.encode(scalar) { buffer.append($0) }
    }

    private mutating func parseUnicodeEscape() throws -> Unicode.Scalar {
        let unit = try parseHex4()
        if (0xD800 ..< 0xDC00).contains(unit), bytes[position...].starts(with: [Byte.backslash, UInt8(ascii: "u")]) {
            let resume = position
            position += 2
            let low = try parseHex4()
            if (0xDC00 ..< 0xE000).contains(low) {
                let value = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00)
                return Unicode.Scalar(value) ?? "\u{FFFD}"
            }
            position = resume
        }
        return Unicode.Scalar(unit) ?? "\u{FFFD}"
    }

    private mutating func parseHex4() throws -> UInt32 {
        guard position + 4 <= bytes.count else {
            throw JSONCodecError.syntax
        }
        var value: UInt32 = 0
        for byte in bytes[position ..< position + 4] {
            guard let digit = hexDigit(byte) else {
                throw JSONCodecError.syntax
            }
            value = value << 4 | digit
        }
        position += 4
        return value
    }

    private func hexDigit(_ byte: UInt8) -> UInt32? {
        switch byte {
        case Byte.zero ... Byte.nine: UInt32(byte - Byte.zero)
        case UInt8(ascii: "a") ... UInt8(ascii: "f"): UInt32(byte - UInt8(ascii: "a") + 10)
        case UInt8(ascii: "A") ... UInt8(ascii: "F"): UInt32(byte - UInt8(ascii: "A") + 10)
        default: nil
        }
    }
}

private struct JSONWriter {
    private enum Work {
        case value(JSONValue)
        case raw(UInt8)
        case key(String)
    }

    var output: [UInt8] = []

    mutating func write(_ root: JSONValue) throws {
        var pending: [Work] = [.value(root)]
        while let work = pending.popLast() {
            switch work {
            case let .raw(byte):
                output.append(byte)
            case let .key(key):
                writeString(key)
                output.append(Byte.colon)
            case let .value(value):
                try write(value, pending: &pending)
            }
        }
    }

    private mutating func write(_ value: JSONValue, pending: inout [Work]) throws {
        switch value {
        case .null:
            output.append(contentsOf: "null".utf8)
        case let .bool(flag):
            output.append(contentsOf: (flag ? "true" : "false").utf8)
        case let .number(number):
            try writeNumber(number)
        case let .string(text):
            writeString(text)
        case let .array(items):
            output.append(Byte.openBracket)
            pending.append(.raw(Byte.closeBracket))
            for (offset, item) in items.enumerated().reversed() {
                pending.append(.value(item))
                if offset > 0 {
                    pending.append(.raw(Byte.comma))
                }
            }
        case let .object(object):
            guard !object.hasDuplicateKeys else {
                throw JSONCodecError.duplicateKey
            }
            output.append(Byte.openBrace)
            pending.append(.raw(Byte.closeBrace))
            for (offset, entry) in object.entries.enumerated().reversed() {
                pending.append(.value(entry.value))
                pending.append(.key(entry.key))
                if offset > 0 {
                    pending.append(.raw(Byte.comma))
                }
            }
        }
    }

    private mutating func writeNumber(_ number: JSONNumber) throws {
        guard number.isIntegerLexeme || number.doubleValue.isFinite else {
            throw JSONCodecError.nonFinite
        }
        guard JSONCodec.isNumberLexeme(number.lexeme) else {
            throw JSONCodecError.syntax
        }
        output.append(contentsOf: number.lexeme.utf8)
    }

    private mutating func writeString(_ text: String) {
        output.append(Byte.quote)
        for byte in text.utf8 {
            switch byte {
            case Byte.quote, Byte.backslash:
                output.append(Byte.backslash)
                output.append(byte)
            case 0x0A:
                output.append(contentsOf: #"\n"#.utf8)
            case 0x0D:
                output.append(contentsOf: #"\r"#.utf8)
            case 0x09:
                output.append(contentsOf: #"\t"#.utf8)
            case 0x00 ..< 0x20:
                let hex = Array("0123456789abcdef".utf8)
                output.append(contentsOf: #"\u00"#.utf8)
                output.append(hex[Int(byte >> 4)])
                output.append(hex[Int(byte & 0x0F)])
            default:
                output.append(byte)
            }
        }
        output.append(Byte.quote)
    }
}
