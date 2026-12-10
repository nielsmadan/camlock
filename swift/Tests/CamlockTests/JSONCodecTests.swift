@testable import Camlock
import Foundation
import Testing

private func decode(_ bytes: [UInt8], floatMode: JSONFloatMode = .finite) throws -> JSONValue {
    try JSONCodec.decode(Data(bytes), floatMode: floatMode)
}

private func decode(_ text: String, floatMode: JSONFloatMode = .finite) throws -> JSONValue {
    try JSONCodec.decode(Data(text.utf8), floatMode: floatMode)
}

private func utf16(_ text: String, bigEndian: Bool) -> [UInt8] {
    text.utf16.flatMap { unit in
        let high = UInt8(unit >> 8)
        let low = UInt8(unit & 0xFF)
        return bigEndian ? [high, low] : [low, high]
    }
}

struct JSONCodecTests {
    @Test func parsesScalarsAndContainers() throws {
        let value = try decode(#" {"a": [1, -0, 2.5e3, true, false, null, "x\n\u00e9\ud83d\ude00"], "b": {}} "#)
        let object = try #require(value.objectValue)
        #expect(object.entries.map(\.key) == ["a", "b"])
        let items = try #require(object["a"]?.arrayValue)
        #expect(items[0].numberValue?.intValue == 1)
        #expect(items[1].numberValue?.lexeme == "-0")
        #expect(items[2].numberValue?.doubleValue == 2500)
        #expect(items[2].numberValue?.isIntegerLexeme == false)
        #expect(Array(items[3 ... 5]) == [true, false, nil])
        #expect(items[6] == .string("x\n\u{E9}\u{1F600}"))
        #expect(object["b"] == .object([:]))
    }

    @Test(arguments: [
        "", " ", "{", "[1,]", #"{"a":1,}"#, "01", "1.", "1e", ".5", "+1", "[1 2]", #"{"a" 1}"#, "{1:2}",
        "tru", "nul", "'a'", #""\x""#, #""\u12""#, "\"a\u{1}\"", "1 2", "[1]]",
    ])
    func rejectsMalformedDocuments(text: String) {
        #expect(throws: JSONCodecError.self) { try decode(text) }
    }

    @Test func rejectsInvalidUTF8() {
        let invalid: [[UInt8]] = [
            [0x22, 0xFF, 0x22], [0x22, 0xC0, 0xAF, 0x22], [0x22, 0xED, 0xA0, 0x80, 0x22],
            [0x22, 0xF4, 0x90, 0x80, 0x80, 0x22], [0x22, 0xE2, 0x82, 0x22],
        ]
        for bytes in invalid {
            #expect(throws: JSONCodecError.encoding) { try decode(bytes) }
        }
    }

    @Test func acceptsByteOrderMarks() throws {
        let text = #"{"k":"caf\u00e9 é 😀"}"#
        let expected = try decode(text)
        #expect(try decode([0xEF, 0xBB, 0xBF] + Array(text.utf8)) == expected)
        #expect(try decode([0xFE, 0xFF] + utf16(text, bigEndian: true)) == expected)
        #expect(try decode([0xFF, 0xFE] + utf16(text, bigEndian: false)) == expected)
        #expect(try decode(utf16(text, bigEndian: true)) == expected)
        #expect(try decode(utf16(text, bigEndian: false)) == expected)
        #expect(throws: JSONCodecError.self) { try decode([0xEF, 0xBB, 0xBF, 0xEF, 0xBB, 0xBF, 0x31]) }
        #expect(throws: JSONCodecError.encoding) { try decode([0xFE, 0xFF, 0x00, 0x22, 0xD8, 0x00, 0x00, 0x22]) }
        #expect(throws: JSONCodecError.encoding) { try decode([0xFF, 0xFE, 0x31]) }
        #expect(throws: JSONCodecError.self) { try JSONCodec.decode(text: "\u{FEFF}{}") }
        #expect(JSONCodec.readObject(text: text) == expected.objectValue)
    }

    @Test func rejectsDuplicateKeysByteExactly() throws {
        #expect(rejectsDuplicateJSONKeys)
        for text in [#"{"name":1,"name":2}"#, #"{"name":1,"\u006eame":2}"#, #"[{"a":{"b":1,"b":1}}]"#] {
            #expect(throws: JSONCodecError.duplicateKey) { try decode(text) }
            #expect(JSONCodec.readObject(Data(text.utf8)) == nil)
        }
        let object = try #require(decode(#"{"é":1,"e\u0301":2}"#).objectValue)
        #expect(object.count == 2)
        #expect(object["\u{E9}"] == 1)
        #expect(object["e\u{301}"] == 2)
        #expect(!object.hasDuplicateKeys)
    }

    @Test func keepsLeadingByteOrderMarkInStrings() throws {
        #expect(try decode(#""\ufeffabc""#) == .string("\u{FEFF}abc"))
        #expect(try decode([0x22, 0xEF, 0xBB, 0xBF, 0x61, 0x22]) == .string("\u{FEFF}a"))
        let object = try #require(decode(#"{"\ufeffk":1,"k":2}"#).objectValue)
        #expect(object.count == 2)
        #expect(object["\u{FEFF}k"] == 1)
    }

    @Test func surrogateEscapes() throws {
        #expect(try decode(#""\ud83d\ude00""#) == .string("\u{1F600}"))
        #expect(try decode(#""\ud800""#) == .string("\u{FFFD}"))
        #expect(try decode(#""\udc00\u0041""#) == .string("\u{FFFD}A"))
        #expect(try decode(#""\ud800\u0041""#) == .string("\u{FFFD}A"))
        #expect(throws: JSONCodecError.duplicateKey) { try decode(#"{"\ud800":1,"\ud801":2}"#) }
    }

    @Test(arguments: ["NaN", "Infinity", "-Infinity", "[NaN]", #"{"a":-Infinity}"#])
    func rejectsNonFiniteConstants(text: String) {
        #expect(throws: JSONCodecError.nonFinite) { try decode(text) }
        #expect(throws: JSONCodecError.nonFinite) { try decode(text, floatMode: .overflowToInfinity) }
    }

    @Test func enforcesIntegerDigitLimit() throws {
        let limit = String(repeating: "9", count: 4300)
        #expect(try decode(limit).numberValue?.lexeme == limit)
        #expect(try decode("-" + limit).numberValue?.isIntegerLexeme == true)
        #expect(throws: JSONCodecError.integerTooLong) { try decode(limit + "9") }
        #expect(throws: JSONCodecError.nonFinite) { try decode(limit + "9.5") }
        #expect(try decode(limit + "9.5", floatMode: .overflowToInfinity).numberValue?.doubleValue == .infinity)
        let fraction = "0." + String(repeating: "1", count: 5000)
        #expect(try decode(fraction).numberValue?.isIntegerLexeme == false)
    }

    @Test func floatModes() throws {
        for text in ["1e309", "-1e309", #"{"limit": 1e400}"#] {
            #expect(throws: JSONCodecError.nonFinite) { try decode(text) }
        }
        #expect(try decode("1e309", floatMode: .overflowToInfinity).numberValue?.doubleValue == .infinity)
        #expect(try decode("-1e309", floatMode: .overflowToInfinity).numberValue?.doubleValue == -.infinity)
        #expect(try decode("1e-400").numberValue?.doubleValue == 0)
    }

    @Test func enforcesDepthLimitIteratively() throws {
        let deepest = String(repeating: "[", count: 1000) + String(repeating: "]", count: 1000)
        var value = try decode(deepest)
        var depth = 0
        while let items = value.arrayValue {
            depth += 1
            value = items.first ?? .null
        }
        #expect(depth == 1000)
        let tooDeep = String(repeating: "[", count: 1001) + String(repeating: "]", count: 1001)
        #expect(throws: JSONCodecError.depth) { try decode(tooDeep) }
        let objects = String(repeating: #"{"a":"#, count: 1001) + "1" + String(repeating: "}", count: 1001)
        #expect(throws: JSONCodecError.depth) { try decode(objects) }
        let huge = String(repeating: "[", count: 100_000)
        #expect(throws: JSONCodecError.depth) { try decode(huge) }
    }

    @Test func deepValuesCompareAndHashIteratively() throws {
        let text = String(repeating: #"{"k":["#, count: 500) + "1" + String(repeating: "]}", count: 500)
        let left = try decode(text)
        let right = try decode(text)
        #expect(left == right)
        #expect(left.hashValue == right.hashValue)
        #expect(try JSONCodec.decode(JSONCodec.encodeValue(left)) == left)
    }

    @Test func orderedSerializationRoundTrip() throws {
        let text = #"{"z":1,"a":[true,null,"q\"\\\n\u0001é"],"m":{"y":2.50,"x":-1E-3}}"#
        let value = try decode(text)
        let encoded = try JSONCodec.encodeValue(value)
        #expect(String(bytes: encoded, encoding: .utf8) ==
            #"{"z":1,"a":[true,null,"q\"\\\n\u0001é"],"m":{"y":2.50,"x":-1E-3}}"#)
        #expect(try JSONCodec.decode(encoded) == value)
        #expect(value.objectValue?.entries.map(\.key) == ["z", "a", "m"])
    }

    @Test func encoderRejectsInvalidValues() throws {
        let duplicate = JSONObject(dictionaryLiteral: ("a", 1), ("a", 2))
        #expect(throws: JSONCodecError.duplicateKey) { try JSONCodec.encodeObject(duplicate) }
        #expect(throws: JSONCodecError.nonFinite) { try JSONCodec.encodeValue(.number(JSONNumber(
            lexeme: "1e999", doubleValue: .infinity, isIntegerLexeme: false,
        ))) }
        #expect(throws: JSONCodecError.syntax) { try JSONCodec.encodeValue(.number(JSONNumber(
            lexeme: "0x1", doubleValue: 1, isIntegerLexeme: true,
        ))) }
        #expect(throws: CamlockError(.invalidRequest)) { try JSONNumber(double: .nan) }
        #expect(try JSONCodec.encodeValue(.number(JSONNumber(double: 0.1))) == Data("0.1".utf8))
        #expect(try JSONCodec.encodeValue([1.5, 2]) == Data("[1.5,2]".utf8))
    }

    @Test func objectConstructionAndLookup() throws {
        #expect(throws: CamlockError(.invalidRequest)) { try JSONObject(uniqueEntries: [("a", 1), ("a", 2)]) }
        let object = try JSONObject(uniqueEntries: [("\u{E9}", 1), ("e\u{301}", 2)])
        #expect(object.containsExactKey("\u{E9}"))
        #expect(object.containsExactKey("e\u{301}"))
        #expect(!object.containsExactKey("e"))
        #expect(object[0].key == "\u{E9}")
        #expect(try object != JSONObject(uniqueEntries: [("e\u{301}", 2), ("\u{E9}", 1)]))
        #expect(JSONValue.string("\u{E9}") != JSONValue.string("e\u{301}"))
        let literal = JSONObject(dictionaryLiteral: ("a", 1), ("b", 2), ("a", 3))
        #expect(literal.hasDuplicateKeys)
        #expect(literal["a"] == 3)
        #expect(literal.count == 3)
    }

    @Test func publicJSONTextAndDataRoundTrip() throws {
        let text = #"{"type":"object","properties":{"n":{"multipleOf":1e-1}},"required":["n"]}"#
        let schema = try JSONObject(json: text)
        #expect(schema["properties"]?.objectValue?["n"]?.objectValue?["multipleOf"]?.numberValue?.lexeme == "1e-1")
        #expect(schema["required"]?.arrayValue == ["n"])
        #expect(schema["type"]?.stringValue == "object")
        #expect(try schema.jsonData() == Data(text.utf8))
        #expect(try JSONObject(json: Data(text.utf8)) == schema)
        #expect(try JSONValue(json: "[true]").arrayValue?.first?.boolValue == true)
        #expect(try JSONValue(json: Data("null".utf8)).jsonData() == Data("null".utf8))
        for invalid in [#"{"a":1,"a":2}"#, "[1]", "{", "NaN"] {
            #expect(throws: CamlockError(.invalidRequest), "\(invalid)") { try JSONObject(json: invalid) }
        }
        #expect(throws: CamlockError(.invalidRequest)) { try JSONValue(json: Data([0xFF])) }
        let duplicated = JSONObject(dictionaryLiteral: ("a", 1), ("a", 2))
        #expect(throws: CamlockError(.invalidRequest)) { try duplicated.jsonData() }
    }
}
