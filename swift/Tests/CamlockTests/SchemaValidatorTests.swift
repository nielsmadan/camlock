@testable import Camlock
import Foundation
import os
import Testing

private final class SteppedClock: Sendable {
    private let base = SuspendingClock().now
    private let offset = OSAllocatedUnfairLock(initialState: Duration.zero)

    func now() -> SuspendingClock.Instant {
        offset.withLock { base + $0 }
    }

    func advance(by duration: Duration) {
        offset.withLock { $0 += duration }
    }
}

private let catastrophic: JSONObject = ["type": "object", "properties": ["value": ["pattern": "^(a+)+$"]]]
private let adversarialText = #"{"value":""# + String(repeating: "a", count: 40) + #"!"}"#

private func expectError(
    _ code: ErrorCode, statusCode: Int? = nil, sourceLocation: SourceLocation = #_sourceLocation,
    _ body: () async throws -> some Any,
) async {
    do {
        _ = try await body()
        Issue.record("Expected \(code.rawValue)", sourceLocation: sourceLocation)
    } catch let error as CamlockError {
        #expect(error == CamlockError(code, statusCode: statusCode), sourceLocation: sourceLocation)
    } catch {
        Issue.record("Unexpected \(error)", sourceLocation: sourceLocation)
    }
}

private func validate(_ schema: JSONObject, _ text: String, limits: ValidationLimits = .standard) async throws
    -> JSONObject
{
    let prepared = try await prepareSchema(schema, limits: limits)
    return try await validateStructuredOutput(text: text, schema: prepared, statusCode: 200, limits: limits)
}

private func nested(_ depth: Int) -> String {
    String(repeating: #"{"child":"#, count: depth) + "{}" + String(repeating: "}", count: depth)
}

private func nestedSchema(_ depth: Int) -> JSONObject {
    var schema: JSONObject = ["type": "object"]
    for _ in 0 ..< depth {
        schema = ["type": "object", "properties": ["child": .object(schema)]]
    }
    return schema
}

struct SchemaValidatorTests {
    @Test func structuredFixtureCases() async throws {
        let structured = try #require(fixtureObject(named: "openrouter")["structured"]?.objectValue)
        let schema = try #require(structured["schema"]?.objectValue)
        let validText = try #require(structured["valid_text"]?.stringValue)
        let parsed = try await validate(schema, validText)
        #expect(JSONValue.object(parsed) == structured["expected"])
        for item in try #require(structured["invalid_text"]?.arrayValue) {
            let text = try #require(item.objectValue?["text"]?.stringValue)
            await expectError(.invalidStructuredOutput, statusCode: 200) { try await validate(schema, text) }
        }
    }

    @Test func exactDecimalConstraints() async throws {
        let schema: JSONObject = [
            "type": "object",
            "properties": [
                "price": ["type": "number", "multipleOf": 0.01, "minimum": 0, "maximum": 0.3],
                "count": ["type": "integer"],
            ],
        ]
        _ = try await validate(schema, #"{"price":0.29,"count":1.0}"#)
        _ = try await validate(schema, #"{"price":0.3,"count":-0}"#)
        for text in [
            #"{"price":0.291}"#, #"{"price":0.3000000000000000001}"#, #"{"price":-0.01}"#,
            #"{"count":1.0000000000000000001}"#, #"{"count":1e-400}"#,
        ] {
            await expectError(.invalidStructuredOutput, statusCode: 200) { try await validate(schema, text) }
        }
    }

    @Test func duplicateKeysAndUnsupportedNumbersAreRejected() async throws {
        let typeEntry = JSONObject.Entry(key: "type", value: "object")
        let duplicateRoot = JSONObject(collecting: [typeEntry, typeEntry])
        let duplicateNested: JSONObject = ["type": "object", "properties": ["a": .object(duplicateRoot)]]
        let infinite: JSONObject = ["type": "object", "default": .number(JSONNumber(
            lexeme: "inf", doubleValue: .infinity, isIntegerLexeme: false,
        ))]
        let longInteger: JSONObject = ["type": "object", "default": .number(JSONNumber(
            lexeme: String(repeating: "9", count: 4301), doubleValue: .infinity, isIntegerLexeme: true,
        ))]
        for schema in [duplicateRoot, duplicateNested, infinite, longInteger, ["type": ["object"]]] {
            await expectError(.invalidSchema) { try await prepareSchema(schema) }
        }
        let schema: JSONObject = ["type": "object"]
        await expectError(.invalidStructuredOutput, statusCode: 200) {
            try await validate(schema, #"{"name":"draft","\u006eame":"final"}"#)
        }
        _ = try await validate(schema, #"{"\u00e9":1,"e\u0301":2}"#)
    }

    @Test func lengthsCountUnicodeScalars() async throws {
        let schema: JSONObject = ["type": "object", "properties": ["value": ["minLength": 2, "maxLength": 2]]]
        _ = try await validate(schema, #"{"value":"e\u0301"}"#)
        await expectError(.invalidStructuredOutput, statusCode: 200) { try await validate(schema, #"{"value":"é"}"#) }
    }

    @Test func referencesResolveOffline() async throws {
        let defs: JSONObject = [
            "type": "object", "$ref": "#/$defs/label",
            "$defs": ["label": ["required": ["name"]]],
        ]
        _ = try await validate(defs, #"{"name":"x"}"#)
        await expectError(.invalidStructuredOutput, statusCode: 200) { try await validate(defs, "{}") }
        let meta = try await prepareSchema(["type": "object", "$ref": "https://json-schema.org/draft/2020-12/schema"])
        #expect(meta.usesRegex)
        #expect(try await !prepareSchema(defs).usesRegex)
        for reference in ["https://schemas.example/remote.json", "#/$defs/missing", "#missing", "other#/a"] {
            await expectError(.invalidSchema) { try await prepareSchema(["type": "object", "$ref": .string(reference)])
            }
        }
    }

    @Test func embeddedIDsAndDynamicReferences() async throws {
        let tree: JSONObject = [
            "$id": "https://schemas.example/strict-tree", "$dynamicAnchor": "node", "type": "object",
            "$ref": "tree", "unevaluatedProperties": false,
            "$defs": ["tree": [
                "$id": "tree", "$dynamicAnchor": "node", "type": "object",
                "properties": ["data": true, "children": ["type": "array", "items": ["$dynamicRef": "#node"]]],
            ]],
        ]
        _ = try await validate(tree, #"{"children":[{"data":1,"children":[{"data":2}]}]}"#)
        await expectError(.invalidStructuredOutput, statusCode: 200) {
            try await validate(tree, #"{"children":[{"data":1,"children":[{"daat":2}]}]}"#)
        }
    }

    @Test func otherDialectsAreRejected() async {
        for dialect in [
            "http://json-schema.org/draft-07/schema#", "http://json-schema.org/draft-04/schema#",
            "https://schemas.example/unknown",
        ] {
            await expectError(.invalidSchema) {
                try await prepareSchema(["type": "object", "$schema": .string(dialect)])
            }
            await expectError(.invalidSchema) {
                try await prepareSchema([
                    "type": "object", "$ref": "#/default", "default": ["$schema": .string(dialect)],
                ])
            }
        }
        for dialect in [
            "https://json-schema.org/draft/2020-12/schema",
            "https://json-schema.org/draft/2020-12/schema#",
        ] {
            await #expect(throws: Never.self) {
                try await prepareSchema(["type": "object", "$schema": .string(dialect)])
            }
        }
    }

    @Test func unevaluatedKeywordsCollectEveryValidBranch() async throws {
        let properties: JSONObject = [
            "type": "object", "unevaluatedProperties": false,
            "anyOf": [["properties": ["a": true]], ["properties": ["b": true]]],
        ]
        _ = try await validate(properties, #"{"a":1,"b":2}"#)
        await expectError(.invalidStructuredOutput, statusCode: 200) { try await validate(properties, #"{"c":1}"#) }
        let items: JSONObject = ["type": "object", "properties": ["value": [
            "unevaluatedItems": false, "anyOf": [["prefixItems": [true]], ["prefixItems": [true, true]]],
        ]]]
        _ = try await validate(items, #"{"value":[1,2]}"#)
        await expectError(.invalidStructuredOutput, statusCode: 200) { try await validate(items, #"{"value":[1,2,3]}"#)
        }
    }

    @Test func regexValidationHasADeadline() async throws {
        let keyed: JSONObject = ["type": "object", "patternProperties": ["^(a+)+$": true]]
        let keyedText = #"{""# + String(repeating: "a", count: 40) + #"!":1}"#
        for (schema, text) in [(catastrophic, adversarialText), (keyed, keyedText)] {
            let clock = VirtualClock()
            let limits = ValidationLimits(regexTimeout: .milliseconds(50), clock: clock.now)
            await expectError(.timeout, statusCode: 200) {
                try await validate(schema, text, limits: limits)
            }
            #expect((.milliseconds(50) ... .milliseconds(100)).contains(clock.elapsed))
        }
        _ = try await validate(
            catastrophic,
            #"{"value":"aaa"}"#,
            limits: ValidationLimits(regexTimeout: .milliseconds(50)),
        )
    }

    @Test func longLinearPatternMatchesAreValid() async throws {
        let schema: JSONObject = ["type": "object", "properties": ["value": ["pattern": "^(?:a|b)*$"]]]
        let text = #"{"value":""# + String(repeating: "ab", count: 100_000) + #""}"#
        _ = try await validate(schema, text)
    }

    @Test func invalidPatternsAreInvalidSchemas() async {
        let pattern: JSONObject = ["type": "object", "properties": ["value": ["pattern": "("]]]
        let keyed: JSONObject = ["type": "object", "patternProperties": ["[": true]]
        await expectError(.invalidSchema) { try await prepareSchema(pattern) }
        await expectError(.invalidSchema) { try await prepareSchema(keyed) }
    }

    @Test func deepNestingIsAnInvalidSchemaWithoutCrashing() async throws {
        let node: JSONObject = [
            "type": "object", "$ref": "#/$defs/node",
            "$defs": ["node": ["type": "object", "properties": ["child": ["$ref": "#/$defs/node"]]]],
        ]
        _ = try await validate(node, nested(50))
        for depth in [500, 998] {
            await expectError(.invalidSchema, statusCode: 200) { try await validate(node, nested(depth)) }
        }
        _ = try await prepareSchema(nestedSchema(40))
        await expectError(.invalidSchema) { try await prepareSchema(nestedSchema(400)) }
    }

    @Test func unclippedBatchTimeoutIsAnItemError() async throws {
        let limits = ValidationLimits(regexTimeout: .milliseconds(50))
        let prepared = try await prepareSchema(catastrophic, limits: limits)
        let validator = BatchSchemaValidator(schema: prepared, pageTimeout: 30, limits: limits)
        await expectError(.timeout, statusCode: 200) { try await validator.validate(
            text: adversarialText,
            statusCode: 200,
        ) }
        #expect(!validator.budgetExhausted)
        try validator.checkBudget(statusCode: 200)
        let parsed = try await validator.validate(text: #"{"value":"aaa"}"#, statusCode: 200)
        #expect(parsed == ["value": "aaa"])
        await expectError(.invalidStructuredOutput, statusCode: 200) {
            try await validator.validate(text: "[]", statusCode: 200)
        }
    }

    @Test func clippedBatchTimeoutExhaustsThePage() async throws {
        let prepared = try await prepareSchema(catastrophic)
        let clock = VirtualClock()
        let validator = BatchSchemaValidator(
            schema: prepared, pageTimeout: 0.05, limits: ValidationLimits(clock: clock.now),
        )
        await expectError(.timeout, statusCode: 200) { try await validator.validate(
            text: adversarialText,
            statusCode: 200,
        ) }
        #expect((.milliseconds(50) ... .milliseconds(100)).contains(clock.elapsed))
        #expect(validator.budgetExhausted)
        #expect(throws: CamlockError(.timeout, statusCode: 200)) { try validator.checkBudget(statusCode: 200) }
    }

    @Test func spentPageBudgetRejectsRegexItemsBeforeValidating() async throws {
        let clock = SteppedClock()
        let limits = ValidationLimits(clock: clock.now)
        let regex = try await prepareSchema(catastrophic, limits: limits)
        let plain = try await prepareSchema(["type": "object"], limits: limits)
        let regexValidator = BatchSchemaValidator(schema: regex, pageTimeout: 1, limits: limits)
        let plainValidator = BatchSchemaValidator(schema: plain, pageTimeout: 1, limits: limits)
        clock.advance(by: .seconds(1))
        #expect(regexValidator.budgetExhausted)
        await expectError(.timeout, statusCode: 200) {
            try await regexValidator.validate(text: #"{"value":"aaa"}"#, statusCode: 200)
        }
        #expect(try await plainValidator.validate(text: "{}", statusCode: 200) == [:])
    }

    @Test func cancellationStopsValidation() async throws {
        let prepared = try await prepareSchema(catastrophic)
        let task = Task {
            try await validateStructuredOutput(
                text: adversarialText, schema: prepared, statusCode: 200,
                limits: ValidationLimits(regexTimeout: .seconds(30)),
            )
        }
        try await Task.sleep(for: .milliseconds(20))
        task.cancel()
        let clock = SuspendingClock()
        let start = clock.now
        await #expect(throws: CancellationError.self) { try await task.value }
        #expect(clock.now - start < .seconds(10))
    }
}

struct URIAndPointerTests {
    @Test func resolvesRFC3986Examples() {
        let base = "http://a/b/c/d;p?q"
        let examples = [
            ("g:h", "g:h"), ("g", "http://a/b/c/g"), ("./g", "http://a/b/c/g"), ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"), ("//g", "http://g"), ("?y", "http://a/b/c/d;p?y"), ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q#s"), ("g#s", "http://a/b/c/g#s"), (";x", "http://a/b/c/;x"),
            ("", "http://a/b/c/d;p?q"), (".", "http://a/b/c/"), ("./", "http://a/b/c/"), ("..", "http://a/b/"),
            ("../g", "http://a/b/g"), ("../..", "http://a/"), ("../../g", "http://a/g"),
            ("../../../g", "http://a/g"), ("/./g", "http://a/g"), ("/../g", "http://a/g"), ("g.", "http://a/b/c/g."),
            ("..g", "http://a/b/c/..g"), ("./../g", "http://a/b/g"), ("./g/.", "http://a/b/c/g/"),
            ("g/./h", "http://a/b/c/g/h"), ("g/../h", "http://a/b/c/h"), ("g;x=1/../y", "http://a/b/c/y"),
        ]
        for (reference, expected) in examples {
            #expect(resolveURI(reference, against: base) == expected, "\(reference)")
        }
        #expect(resolveURI("record", against: "") == "record")
        #expect(resolveURI("record", against: "https://schemas.example/root") == "https://schemas.example/record")
    }

    @Test func splitsFragmentsAndPointers() {
        #expect(splitFragment("https://x/a#/b") == ("https://x/a", "/b"))
        #expect(splitFragment("https://x/a") == ("https://x/a", ""))
        #expect(strippingTrailingHashes("https://x/a##") == "https://x/a")
        #expect(JSONPointer.segments("/a~1b/%25/c%2Fd/") == ["a~1b", "%", "c", "d", ""])
        #expect(JSONPointer.unescaped("a~1b~0c~01") == "a/b~c~1")
        #expect(JSONPointer.segments("a") == nil)
        #expect(JSONPointer.segments("/%FF") == nil)
        #expect(JSONPointer.arrayIndex("01") == 1)
        #expect(JSONPointer.arrayIndex("-1") == nil)
    }
}
