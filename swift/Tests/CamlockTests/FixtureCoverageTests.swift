@testable import Camlock
import Foundation
import Testing

/// Fixture cases whose inputs Swift's static types cannot express (non-enum strings, non-integer token counts).
let unrepresentableFixtureCases: [String: Set<String>] = [
    "request_options": [
        "unknown_reasoning_effort",
        "uppercase_reasoning_effort",
        "non_string_reasoning_effort",
        "fractional_max_output_tokens",
        "integral_float_max_output_tokens",
        "boolean_max_output_tokens",
        "string_max_output_tokens",
    ],
]

private let fixtureDrivers: [String: [String: String]] = [
    "contracts": [
        "settings.valid": "validSettingsRoundTripThroughMappingAndCodable",
        "settings.invalid": "invalidSettingsAreRejectedByMappingAndCodable",
        "task_privacy.valid": "taskPrivacyFixtures",
        "task_privacy.invalid": "taskPrivacyFixtures",
        "level_models": "levelAndPinnedModelFixtures",
        "pinned_models": "levelAndPinnedModelFixtures",
    ],
    "openrouter": [
        "key_checks": "keyChecks",
        "key_status_responses": "keyStatusResponses",
        "model_info_responses": "modelInfoResponses",
        "model_list_responses": "modelListResponses",
        "http_errors": "httpErrors",
        "embedded_errors": "embeddedErrors",
        "completion_choices": "completionChoices",
        "completion_responses": "completionResponses",
        "request_options": "requestOptions",
        "usage": "usage",
        "decision_responses": "decisionResponses",
        "choice_responses": "choiceResponses",
        "embedding_responses": "embeddingResponses",
        "rerank_responses": "rerankResponses",
        "structured": "structuredCompletion",
        "structured.invalid_text": "structuredCompletion",
        "batch_submit_responses": "batchSubmitResponses",
        "batch_status_responses": "batchStatusResponses",
        "batch_results_responses": "batchResultsResponses",
        "batch_cancel_responses": "batchCancelResponses",
        "batch_delete_responses": "batchDeleteResponses",
    ],
    "vercel": [
        "key_checks": "vercelKeyChecks",
        "key_status_responses": "vercelKeyStatusResponses",
        "model_info_responses": "vercelModelInfoResponses",
        "model_list_responses": "vercelModelListResponses",
        "http_errors": "vercelHttpErrors",
        "completion_choices": "vercelCompletionChoices",
        "completion_responses": "vercelCompletionResponses",
        "request_options": "vercelRequestOptions",
        "usage": "vercelUsage",
        "structured": "vercelStructuredCompletion",
        "structured.invalid_text": "vercelStructuredCompletion",
        "embedding_responses": "vercelEmbeddingResponses",
        "rerank_responses": "vercelRerankResponses",
        "unsupported_operations": "vercelUnsupportedOperations",
    ],
    "requesty": [
        "key_checks": "requestyKeyChecks",
        "model_info_responses": "requestyModelInfoResponses",
        "model_list_responses": "requestyModelListResponses",
        "http_errors": "requestyHttpErrors",
        "completion_choices": "requestyCompletionChoices",
        "completion_responses": "requestyCompletionResponses",
        "request_options": "requestyRequestOptions",
        "usage": "requestyUsage",
        "structured": "requestyStructuredCompletion",
        "structured.invalid_text": "requestyStructuredCompletion",
        "embedding_responses": "requestyEmbeddingResponses",
        "unsupported_operations": "requestyUnsupportedOperations",
    ],
]

private let testSources: [String: String] = {
    let directory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    let files = (try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)) ?? []
    var sources: [String: String] = [:]
    for file in files where file.pathExtension == "swift" && file.lastPathComponent != "FixtureCoverageTests.swift" {
        sources[file.lastPathComponent] = try? String(contentsOf: file, encoding: .utf8)
    }
    return sources
}()

private func fixtureGroups(_ fixture: JSONObject) -> [String: JSONValue] {
    var groups: [String: JSONValue] = [:]
    for entry in fixture {
        switch entry.value {
        case .array:
            groups[entry.key] = entry.value
        case let .object(child):
            let lists = child.filter {
                if case .array = $0.value {
                    true
                } else {
                    false
                }
            }
            if lists.count != child.count {
                groups[entry.key] = entry.value
            }
            for list in lists {
                groups["\(entry.key).\(list.key)"] = list.value
            }
        default:
            continue
        }
    }
    return groups
}

private func caseIdentifier(_ item: JSONObject) -> String? {
    if let name = item["name"]?.stringValue {
        return name
    }
    if let status = integerValue(item["status"]) {
        return "\(status)"
    }
    return item["level"]?.stringValue
}

private func driverBody(_ driver: String) -> String? {
    for source in testSources.values {
        var searchStart = source.startIndex
        while let declaration = source.range(of: "func \(driver)(", range: searchStart ..< source.endIndex) {
            searchStart = declaration.upperBound
            guard source[source.startIndex ..< declaration.lowerBound].suffix(60).contains("@Test") else {
                continue
            }
            let rest = source[declaration.upperBound...]
            let end = rest.range(of: "@Test")?.lowerBound ?? rest.endIndex
            return String(source[declaration.lowerBound ..< end])
        }
    }
    return nil
}

private func isUnrepresentableRequestOption(_ item: JSONObject) -> Bool {
    let options = item["options"]?.objectValue ?? [:]
    switch options["reasoning_effort"] {
    case nil, .null?: break
    case let .string(name)? where exactCase(name, of: ReasoningEffort.self) != nil: break
    default: return true
    }
    switch options["max_output_tokens"] {
    case nil, .null?: return false
    case let value?: return integerValue(value) == nil
    }
}

struct FixtureCoverageTests {
    @Test(arguments: ["contracts", "openrouter", "vercel", "requesty"])
    func everyFixtureGroupHasADriver(file: String) throws {
        let groups = try fixtureGroups(fixtureObject(named: file))
        let drivers = try #require(fixtureDrivers[file])
        #expect(Set(groups.keys) == Set(drivers.keys), "\(file) groups and drivers differ")
        for (group, driver) in drivers {
            let body = try #require(driverBody(driver), "\(file) \(group): no @Test func \(driver)")
            for component in group.split(separator: ".") {
                #expect(body.contains("\"\(component)\""), "\(driver) does not read \(file) \(group)")
            }
            let path = group.split(separator: ".").map { "\"\($0)\"" }.joined(separator: ", ")
            let loops = ["openRouterCases", "contractCases", "vercelCases", "requestyCases"].map {
                "for item in try \($0)(\(path)) {"
            }
            if body.contains("Cases(\(path)") {
                #expect(
                    loops.contains { body.contains($0) },
                    "\(driver) must loop over every \(file) \(group) case without a filter",
                )
            }
        }
    }

    @Test(arguments: ["contracts", "openrouter", "vercel", "requesty"])
    func everyCaseHasAUniqueIdentifier(file: String) throws {
        for (group, value) in try fixtureGroups(fixtureObject(named: file)) {
            guard case let .array(items) = value else {
                let object = try #require(value.objectValue, "\(file) \(group)")
                #expect(!object.isEmpty, "\(file) \(group)")
                continue
            }
            #expect(!items.isEmpty, "\(file) \(group) is empty")
            let identifiers = try items.map { item in
                try #require(item.objectValue.flatMap(caseIdentifier), "\(file) \(group): unidentified case \(item)")
            }
            #expect(Set(identifiers).count == identifiers.count, "\(file) \(group) has duplicate case identifiers")
        }
    }

    @Test(arguments: ["openrouter", "vercel", "requesty"])
    func unrepresentableAllowlistIsExactAndCurrent(file: String) throws {
        let groups = try fixtureGroups(fixtureObject(named: file))
        for (group, names) in unrepresentableFixtureCases {
            let items = try #require(groups[group]?.arrayValue, "\(file): allowlisted group \(group) is gone")
                .compactMap(\.objectValue)
            let present = Set(items.compactMap(caseIdentifier))
            #expect(
                names.isSubset(of: present),
                "\(file): stale allowlist entries: \(names.subtracting(present).sorted())",
            )
            for item in items where names.contains(caseName(item)) {
                #expect(
                    item["error"]?.stringValue == "invalid_request",
                    "\(file) \(caseName(item)) must be rejected",
                )
            }
        }
        let options = try #require(groups["request_options"]?.arrayValue).compactMap(\.objectValue)
        let unrepresentable = Set(options.filter(isUnrepresentableRequestOption).map(caseName))
        #expect(unrepresentable == unrepresentableFixtureCases["request_options"], "\(file)")
        #expect(Set(unrepresentableFixtureCases.keys) == ["request_options"])
    }
}
