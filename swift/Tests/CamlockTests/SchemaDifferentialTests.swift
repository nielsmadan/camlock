@testable import Camlock
import Foundation
import Testing

private let scripts = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    .appendingPathComponent("scripts")
private let python = scripts.deletingLastPathComponent().deletingLastPathComponent()
    .appendingPathComponent("python/.venv/bin/python")
private let pythonAvailable = FileManager.default.isExecutableFile(atPath: python.path)

private struct SchemaCase {
    let name: String
    let schema: JSONObject
    let text: String
    let expected: String
}

private func schemaCases() throws -> [SchemaCase] {
    let data = try Data(contentsOf: scripts.appendingPathComponent("schema_differential_cases.json"))
    let cases = try #require(JSONCodec.readObject(data)?["cases"]?.arrayValue)
    return try cases.map { value in
        let object = try #require(value.objectValue)
        return try SchemaCase(
            name: #require(object["name"]?.stringValue),
            schema: #require(object["schema"]?.objectValue),
            text: #require(object["text"]?.stringValue),
            expected: #require(object["expected"]?.stringValue),
        )
    }
}

private func swiftOutcome(_ schemaCase: SchemaCase) async -> String {
    do {
        let prepared = try await prepareSchema(schemaCase.schema)
        _ = try await validateStructuredOutput(text: schemaCase.text, schema: prepared, statusCode: 200)
        return "valid"
    } catch let error as CamlockError {
        return error.code.rawValue
    } catch {
        return "unexpected"
    }
}

private func pythonOutcomes() throws -> [String: String] {
    let process = Process()
    let output = Pipe()
    process.executableURL = python
    process.arguments = ["-B", scripts.appendingPathComponent("check_schema_differential.py").path, "--emit"]
    process.standardOutput = output
    try process.run()
    let data = output.fileHandleForReading.readDataToEndOfFile()
    process.waitUntilExit()
    #expect(process.terminationStatus == 0)
    let text = try #require(String(bytes: data, encoding: .utf8))
    var outcomes: [String: String] = [:]
    for line in text.split(separator: "\n") {
        let columns = line.split(separator: "\t")
        try #require(columns.count == 2)
        outcomes[String(columns[0])] = String(columns[1])
    }
    return outcomes
}

struct SchemaDifferentialTests {
    @Test func swiftMatchesTheSharedExpectations() async throws {
        for schemaCase in try schemaCases() {
            let outcome = await swiftOutcome(schemaCase)
            #expect(outcome == schemaCase.expected, "\(schemaCase.name)")
        }
    }

    @Test(.enabled(if: pythonAvailable))
    func swiftMatchesPythonReference() async throws {
        let cases = try schemaCases()
        let reference = try pythonOutcomes()
        #expect(reference.count == cases.count)
        for schemaCase in cases {
            let outcome = await swiftOutcome(schemaCase)
            #expect(outcome == reference[schemaCase.name], "\(schemaCase.name)")
        }
    }
}
