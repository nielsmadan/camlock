import Foundation

public struct JSONNumber: Sendable, Hashable {
    public let lexeme: String
    public let doubleValue: Double
    public let isIntegerLexeme: Bool

    public var intValue: Int? {
        isIntegerLexeme ? Int(lexeme) : nil
    }

    public init(integer value: Int) {
        self.init(lexeme: String(value), doubleValue: Double(value), isIntegerLexeme: true)
    }

    public init(double value: Double) throws {
        guard value.isFinite else {
            throw CamlockError(.invalidRequest)
        }
        self.init(lexeme: "\(value)", doubleValue: value, isIntegerLexeme: false)
    }

    package init(lexeme: String, doubleValue: Double, isIntegerLexeme: Bool) {
        self.lexeme = lexeme
        self.doubleValue = doubleValue
        self.isIntegerLexeme = isIntegerLexeme
    }

    public static func == (left: Self, right: Self) -> Bool {
        exactEqual(left.lexeme, right.lexeme) && left.isIntegerLexeme == right.isIntegerLexeme
            && left.doubleValue.bitPattern == right.doubleValue.bitPattern
    }

    public func hash(into hasher: inout Hasher) {
        hasher.combine(ExactString(lexeme))
        hasher.combine(isIntegerLexeme)
    }
}

public struct JSONObject: Sendable, Hashable, ExpressibleByDictionaryLiteral, RandomAccessCollection {
    public struct Entry: Sendable, Hashable {
        public let key: String
        public let value: JSONValue

        public init(key: String, value: JSONValue) {
            self.key = key
            self.value = value
        }

        public static func == (left: Self, right: Self) -> Bool {
            exactEqual(left.key, right.key) && left.value == right.value
        }

        public func hash(into hasher: inout Hasher) {
            hasher.combine(ExactString(key))
            hasher.combine(value)
        }
    }

    public let entries: [Entry]
    private let index: [ExactString: Int]
    let hasDuplicateKeys: Bool

    public var startIndex: Int {
        entries.startIndex
    }

    public var endIndex: Int {
        entries.endIndex
    }

    public subscript(position: Int) -> Entry {
        entries[position]
    }

    public subscript(key: String) -> JSONValue? {
        index[ExactString(key)].map { entries[$0].value }
    }

    public func containsExactKey(_ key: String) -> Bool {
        index[ExactString(key)] != nil
    }

    public init(_ entries: [Entry] = []) throws {
        self.init(collecting: entries)
        guard !hasDuplicateKeys else {
            throw CamlockError(.invalidRequest)
        }
    }

    public init(uniqueEntries: [(String, JSONValue)]) throws {
        try self.init(uniqueEntries.map { Entry(key: $0.0, value: $0.1) })
    }

    public init(dictionaryLiteral elements: (String, JSONValue)...) {
        self.init(collecting: elements.map { Entry(key: $0.0, value: $0.1) })
    }

    init(collecting entries: [Entry]) {
        var index: [ExactString: Int] = [:]
        index.reserveCapacity(entries.count)
        for (position, entry) in entries.enumerated() {
            index[ExactString(entry.key)] = position
        }
        self.init(entries: entries, index: index)
    }

    init(entries: [Entry], index: [ExactString: Int]) {
        self.entries = entries
        self.index = index
        hasDuplicateKeys = index.count != entries.count
    }

    public static func == (left: Self, right: Self) -> Bool {
        JSONValue.object(left) == JSONValue.object(right)
    }

    public func hash(into hasher: inout Hasher) {
        JSONValue.object(self).hash(into: &hasher)
    }
}

public enum JSONValue: Sendable, Hashable,
    ExpressibleByNilLiteral, ExpressibleByBooleanLiteral,
    ExpressibleByIntegerLiteral, ExpressibleByFloatLiteral,
    ExpressibleByStringLiteral, ExpressibleByArrayLiteral,
    ExpressibleByDictionaryLiteral
{
    case null
    case bool(Bool)
    case number(JSONNumber)
    case string(String)
    case array([JSONValue])
    case object(JSONObject)

    public init(nilLiteral _: ()) {
        self = .null
    }

    public init(booleanLiteral value: Bool) {
        self = .bool(value)
    }

    public init(integerLiteral value: Int) {
        self = .number(JSONNumber(integer: value))
    }

    public init(floatLiteral value: Double) {
        self = .number(JSONNumber(lexeme: "\(value)", doubleValue: value, isIntegerLexeme: false))
    }

    public init(stringLiteral value: String) {
        self = .string(value)
    }

    public init(arrayLiteral elements: JSONValue...) {
        self = .array(elements)
    }

    public init(dictionaryLiteral elements: (String, JSONValue)...) {
        self = .object(JSONObject(collecting: elements.map { JSONObject.Entry(key: $0.0, value: $0.1) }))
    }

    public var objectValue: JSONObject? {
        if case let .object(value) = self {
            value
        } else {
            nil
        }
    }

    public var arrayValue: [JSONValue]? {
        if case let .array(value) = self {
            value
        } else {
            nil
        }
    }

    public var stringValue: String? {
        if case let .string(value) = self {
            value
        } else {
            nil
        }
    }

    public var boolValue: Bool? {
        if case let .bool(value) = self {
            value
        } else {
            nil
        }
    }

    public var numberValue: JSONNumber? {
        if case let .number(value) = self {
            value
        } else {
            nil
        }
    }

    public static func == (left: Self, right: Self) -> Bool {
        var pending = [(left, right)]
        while let (left, right) = pending.popLast() {
            switch (left, right) {
            case (.null, .null):
                continue
            case let (.bool(left), .bool(right)):
                guard left == right else { return false }
            case let (.number(left), .number(right)):
                guard left == right else { return false }
            case let (.string(left), .string(right)):
                guard exactEqual(left, right) else { return false }
            case let (.array(left), .array(right)):
                guard left.count == right.count else { return false }
                pending.append(contentsOf: zip(left, right))
            case let (.object(left), .object(right)):
                guard left.count == right.count,
                      zip(left.entries, right.entries).allSatisfy({ exactEqual($0.key, $1.key) })
                else { return false }
                pending.append(contentsOf: zip(left.entries.lazy.map(\.value), right.entries.lazy.map(\.value)))
            default:
                return false
            }
        }
        return true
    }

    public func hash(into hasher: inout Hasher) {
        var pending = [self]
        while let value = pending.popLast() {
            switch value {
            case .null:
                hasher.combine(0 as UInt8)
            case let .bool(flag):
                hasher.combine(1 as UInt8)
                hasher.combine(flag)
            case let .number(number):
                hasher.combine(2 as UInt8)
                hasher.combine(number)
            case let .string(text):
                hasher.combine(3 as UInt8)
                hasher.combine(ExactString(text))
            case let .array(items):
                hasher.combine(4 as UInt8)
                hasher.combine(items.count)
                pending.append(contentsOf: items.reversed())
            case let .object(object):
                hasher.combine(5 as UInt8)
                hasher.combine(object.count)
                for entry in object.entries {
                    hasher.combine(ExactString(entry.key))
                }
                pending.append(contentsOf: object.entries.reversed().map(\.value))
            }
        }
    }
}

public extension JSONValue {
    init(json data: Data) throws {
        do {
            self = try JSONCodec.decode(data)
        } catch {
            throw CamlockError(.invalidRequest)
        }
    }

    init(json text: String) throws {
        do {
            self = try JSONCodec.decode(text: text)
        } catch {
            throw CamlockError(.invalidRequest)
        }
    }

    func jsonData() throws -> Data {
        do {
            return try JSONCodec.encodeValue(self)
        } catch {
            throw CamlockError(.invalidRequest)
        }
    }
}

public extension JSONObject {
    init(json data: Data) throws {
        guard let object = try JSONValue(json: data).objectValue else {
            throw CamlockError(.invalidRequest)
        }
        self = object
    }

    init(json text: String) throws {
        guard let object = try JSONValue(json: text).objectValue else {
            throw CamlockError(.invalidRequest)
        }
        self = object
    }

    func jsonData() throws -> Data {
        try JSONValue.object(self).jsonData()
    }
}
