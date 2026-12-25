import hashlib
import json
import os
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CACHE = ROOT / ".cache"
VERSION = "0.1.0"

CONSUMER = r'''
import Camlock
import Foundation

enum ProbeFailure: Error { case failed(String) }

func expect(_ condition: Bool, _ message: String) throws {
    if !condition { throw ProbeFailure.failed(message) }
}

final class SyntheticTransport: HTTPTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var log: [String] = []

    var steps: [String] {
        lock.withLock { log }
    }

    private func record(_ step: String) {
        lock.withLock { log.append(step) }
    }

    func send(_ request: HTTPRequest) async throws -> HTTPResponse {
        let path = request.url.path
        let query = request.url.query ?? ""
        let hasAuth = request.headers.keys.contains { $0.lowercased() == "authorization" }
        let suffix = request.url.host == "router.requesty.ai" && request.method.rawValue == "GET" && path == "/v1/models"
            ? (hasAuth ? " (requesty auth)" : " (requesty public)")
            : ""
        record("\(request.method.rawValue) \(path)\(query.isEmpty ? "" : "?" + query)\(suffix)")
        let body = request.body.flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any]
        let authorized = request.headers.contains { $0.key.lowercased() == "authorization" && $0.value == "Bearer synthetic-key" }
        let vercelAuthorized = request.headers.contains { $0.key.lowercased() == "authorization" && $0.value == "Bearer synthetic-vercel-key" }
        let requestyAuthorized = request.headers.contains { $0.key.lowercased() == "authorization" && $0.value == "Bearer synthetic-requesty-key" }
        switch (request.method.rawValue, path) {
        case ("GET", "/api/v1/key"):
            try expect(authorized, "key status authorization")
            return try json(["data": ["is_management_key": false, "limit": 5, "limit_remaining": 3.5, "usage": 1.5]])
        case ("GET", "/v1/credits"):
            try expect(vercelAuthorized, "vercel credits authorization")
            return try json(["balance": "12.50", "total_used": "3.25"])
        case ("POST", "/v1/chat/completions"):
            if requestyAuthorized {
                let schema = ((body?["response_format"] as? [String: Any])?["json_schema"] as? [String: Any])?["schema"]
                let content: String
                if schema == nil {
                    try expect(body?["reasoning_effort"] as? String == "min" && body?["reasoning"] == nil, "requesty reasoning_effort")
                    content = "Synthetic requesty summary."
                } else {
                    content = #"{"label":{"category":"billing","reason":"Duplicate"}}"#
                }
                return try json(["model": body?["model"] ?? "", "choices": [["finish_reason": "stop", "message": ["content": content]]],
                                 "usage": ["prompt_tokens": 3, "completion_tokens": 2, "cost": 0.0001]])
            }
            try expect(vercelAuthorized, "vercel chat authorization")
            let schema = ((body?["response_format"] as? [String: Any])?["json_schema"] as? [String: Any])?["schema"]
            let content = schema == nil ? "Synthetic vercel summary." : #"{"label":{"category":"billing","reason":"Duplicate"}}"#
            return try json(["model": body?["model"] ?? "", "choices": [["finish_reason": "stop", "message": ["content": content]]],
                             "usage": ["prompt_tokens": 3, "completion_tokens": 2, "cost": 0.0001]])
        case ("POST", "/v1/embeddings"):
            if requestyAuthorized {
                let vectors: [[Float]] = [[0.25, 0.5], [1, 2]]
                let data = vectors.enumerated().map { index, vector -> [String: Any] in
                    var bytes = Data()
                    for value in vector { withUnsafeBytes(of: value.bitPattern.littleEndian) { bytes.append(contentsOf: $0) } }
                    return ["index": index, "embedding": bytes.base64EncodedString()]
                }
                return try json(["model": "example/serving-requesty-embedding", "data": data,
                                 "usage": ["prompt_tokens": 6, "total_tokens": 6]])
            }
            try expect(vercelAuthorized, "vercel embed authorization")
            let vectors: [[Float]] = [[0.25, 0.5], [1, 2]]
            let data = vectors.enumerated().map { index, vector -> [String: Any] in
                var bytes = Data()
                for value in vector { withUnsafeBytes(of: value.bitPattern.littleEndian) { bytes.append(contentsOf: $0) } }
                return ["index": index, "embedding": bytes.base64EncodedString()]
            }
            return try json(["model": "example/serving-vercel-embedding", "data": data,
                             "usage": ["prompt_tokens": 6, "total_tokens": 6]])
        case ("POST", "/v1/rerank"):
            try expect(vercelAuthorized, "vercel rerank authorization")
            return try json(["results": [["index": 0, "relevance_score": 0.25], ["index": 2, "relevance_score": 0.75]]])
        case ("GET", "/v1/models"):
            if request.url.host == "router.requesty.ai", request.headers.keys.contains(where: { $0.lowercased() == "authorization" }) {
                try expect(requestyAuthorized, "requesty verify authorization")
                return try json(["data": [requestyEntry]])
            }
            try expect(!request.headers.keys.contains { $0.lowercased() == "authorization" }, "models anonymous")
            return try json(["data": [vercelEntry, requestyEntry]])
        case ("POST", "/api/v1/chat/completions"):
            try expect(authorized, "chat authorization")
            let schema = ((body?["response_format"] as? [String: Any])?["json_schema"] as? [String: Any])?["schema"]
            let content = schema == nil ? "Synthetic summary." : #"{"label":{"category":"billing","reason":"Duplicate"}}"#
            return try json(["model": body?["model"] ?? "", "choices": [["finish_reason": "stop", "message": ["content": content]]],
                             "usage": ["prompt_tokens": 3, "completion_tokens": 2, "cost": 0.0001]])
        case ("POST", "/api/alpha/decisions"):
            try expect(authorized, "decision authorization")
            let questions = body?["questions"] as? [String: Any] ?? [:]
            let answers: [String: Any] = questions["choice"] == nil
                ? ["overdue": ["type": "noul", "noul": 0.93]]
                : ["choice": ["type": "choice", "choice": "billing", "probabilities": ["support": 0.25, "billing": 0.75]]]
            return try json(["model": "example/serving-decision-model", "answers": answers,
                             "usage": ["input_tokens": 10, "output_tokens": 0, "cost": 0.0001]])
        case ("POST", "/api/v1/embeddings"):
            let vectors: [[Float]] = [[0.25, 0.5], [1, 2]]
            let data = vectors.enumerated().map { index, vector -> [String: Any] in
                var bytes = Data()
                for value in vector { withUnsafeBytes(of: value.bitPattern.littleEndian) { bytes.append(contentsOf: $0) } }
                return ["index": index, "embedding": bytes.base64EncodedString()]
            }
            return try json(["model": "example/serving-embedding-model", "data": data,
                             "usage": ["prompt_tokens": 6, "total_tokens": 6]])
        case ("POST", "/api/v1/rerank"):
            return try json(["model": "example/serving-rerank-model",
                             "results": [["index": 0, "relevance_score": 0.25], ["index": 2, "relevance_score": 0.75]]])
        case ("GET", "/api/v1/model/example/embedding-model"):
            return try json(["data": entry])
        case ("GET", "/api/v1/models"):
            try expect(query == "output_modalities=embeddings", "models query")
            return try json(["data": [entry]])
        case ("GET", "/api/v1/endpoints/zdr"):
            return try json(["data": [["model_id": "example/embedding-model", "safety_retention": false]]])
        case ("POST", "/api/v1/batches"):
            try expect(authorized, "batch authorization")
            return try json(["id": "batch_probe", "status": "validating"], status: 202)
        case ("GET", "/api/v1/batches/batch_probe"):
            return try json(["id": "batch_probe", "status": "completed", "model": "example/batch-model",
                             "request_counts": ["total": 2, "completed": 1, "failed": 1]])
        case ("GET", "/api/v1/batches/batch_probe/results"):
            try expect(query.contains("cursor=cursor-1") && query.contains("limit=100"), "results query")
            let text = #"{"label":{"category":"billing","reason":"Duplicate"}}"#
            return try json(["data": [
                ["custom_id": "invoice-1", "error": NSNull(), "response": ["status_code": 200, "body": [
                    "model": "example/serving-batch-model",
                    "choices": [["finish_reason": "stop", "message": ["role": "assistant", "content": text]]]]]],
                ["custom_id": "invoice-2", "response": NSNull(), "error": ["code": 500, "message": "synthetic"]],
            ], "has_more": false, "next_cursor": NSNull()])
        case ("POST", "/api/v1/batches/batch_probe/cancel"):
            return try json(["id": "batch_probe", "status": "cancelling"])
        case ("DELETE", "/api/v1/batches/batch_probe"):
            return try json(["id": "batch_probe", "object": "batch"])
        default:
            throw ProbeFailure.failed("unexpected request \(request.method.rawValue) \(path)")
        }
    }

    private let entry: [String: Any] = [
        "id": "example/embedding-model", "name": "Example: Embedding Model", "context_length": 8192,
        "pricing": ["prompt": "0.00000002", "completion": "0"], "supported_parameters": [],
        "endpoints": ["/api/v1/embeddings"],
    ]

    private let vercelEntry: [String: Any] = [
        "id": "example/vercel-embed", "name": "Example: Vercel Embed", "type": "embedding",
        "context_window": 8192, "pricing": ["input": "0.00000002", "output": "0"],
    ]

    private let requestyEntry: [String: Any] = [
        "id": "example/requesty-embed", "name": "Example: Requesty Embed", "api": "embedding",
        "context_window": 8192, "pricing": [["prompt_tokens_threshold": 0, "input_price": 0.00000002, "output_price": 0]],
    ]

    private func json(_ value: [String: Any], status: Int = 200) throws -> HTTPResponse {
        HTTPResponse(statusCode: status, headers: ["Content-Type": "application/json"],
                     body: try JSONSerialization.data(withJSONObject: value))
    }
}

struct Label: Decodable, Equatable {
    struct Body: Decodable, Equatable { let category: String; let reason: String }
    let label: Body
}

let labelSchema: JSONObject = [
    "type": "object",
    "properties": ["label": [
        "type": "object",
        "properties": ["category": ["type": "string"], "reason": ["type": "string"]],
        "required": ["category", "reason"], "additionalProperties": false,
    ]],
    "required": ["label"], "additionalProperties": false,
]

@main struct Probe {
    static func main() async throws {
        let settings = try ConnectionSettings.fromMapping(["provider": "openrouter", "credential_source": "environment"])
        try expect(settings == ConnectionSettings(provider: .openrouter, credentialSource: .environment), "fromMapping")
        let encoded = try JSONEncoder().encode(settings)
        try expect(try JSONDecoder().decode(ConnectionSettings.self, from: encoded) == settings, "Codable round trip")
        try expect(settings.toMapping() == ["provider": "openrouter", "credential_source": "environment"], "toMapping")
        do {
            _ = try JSONDecoder().decode(ConnectionSettings.self, from: Data(#"{"provider":"openrouter","credential_source":"environment","x":"y"}"#.utf8))
            throw ProbeFailure.failed("extra settings key accepted")
        } catch let error as CamlockError { try expect(error.code == .invalidSettings, "settings error") }

        let memory = InMemoryKeyStore()
        try memory.setKey("stored-key", for: .openrouter)
        try memory.setKey("stored-vercel-key", for: .vercel)
        try memory.setKey("stored-requesty-key", for: .requesty)
        try expect(try memory.getKey(for: .openrouter) == "stored-key", "InMemoryKeyStore openrouter")
        try expect(try memory.getKey(for: .vercel) == "stored-vercel-key", "InMemoryKeyStore vercel")
        try expect(try memory.getKey(for: .requesty) == "stored-requesty-key", "InMemoryKeyStore requesty")
        _ = try KeychainStore(appID: "io.example.camlock-probe")
        _ = try KeychainStore(appID: "io.example.camlock-probe", mode: .legacyLogin)

        let embedModel = "example/embedding-model"
        let vercelEmbedModel = "example/vercel-embed"
        let requestyEmbedModel = "example/requesty-embed"
        let tasks = try [
            ModelTask(name: "summary", model: .level(.small)),
            ModelTask(name: "labels", model: .level(.standard)),
            ModelTask(name: "review", model: .models([.openrouter: "example/decision-model"])),
            ModelTask(name: "embed", model: .models([.openrouter: embedModel, .vercel: vercelEmbedModel, .requesty: requestyEmbedModel])),
            ModelTask(name: "rank", model: .models([.openrouter: "example/rerank-model", .vercel: "example/vercel-rerank"])),
            ModelTask(name: "batch", model: .models([.openrouter: "example/batch-model"])),
        ]
        let transport = SyntheticTransport()
        let client = try Client(
            tasks: tasks, keyStore: memory,
            environment: [
                "OPENROUTER_API_KEY": "synthetic-key",
                "AI_GATEWAY_API_KEY": "synthetic-vercel-key",
                "REQUESTY_API_KEY": "synthetic-requesty-key",
            ],
            transport: transport
        )
        try expect(client.canSaveKeys, "canSaveKeys")
        try expect(try client.status(for: settings).keyAvailable, "status")
        let keyStatus = try await client.keyStatus(settings)
        guard case let .keyLimit(limitStatus) = keyStatus,
              limitStatus.provider == .openrouter && limitStatus.limit == 5 && limitStatus.remaining == 3.5
        else { throw ProbeFailure.failed("openrouter keyStatus") }
        let messages = [Message(role: .user, content: "Synthetic prompt")]

        let summary = try await client.complete(settings, task: "summary", messages: messages)
        try expect(summary.text == "Synthetic summary." && summary.parsed == nil, "plain completion")
        let structured = try await client.complete(settings, task: "labels", messages: messages, schema: labelSchema)
        let label = try structured.decode(Label.self)
        try expect(label == Label(label: .init(category: "billing", reason: "Duplicate")), "structured decode")
        do {
            _ = try summary.decode(Label.self)
            throw ProbeFailure.failed("decode accepted missing parsed output")
        } catch let error as CamlockError { try expect(error.code == .invalidStructuredOutput, "decode error") }

        let decision = try await client.decide(settings, task: "review", state: "s", questions: ["overdue": "Is it?"])
        try expect(decision.answers["overdue"] == 0.93, "decide")
        let choice = try await client.choose(settings, task: "review", state: "s", instructions: "Pick",
                                             options: [ChoiceOption(name: "support", description: "Support"),
                                                       ChoiceOption(name: "billing", description: "Billing")])
        try expect(choice.winner == "billing" && choice.probability(for: "support") == 0.25, "choose")
        let embeddings = try await client.embed(settings, task: "embed", texts: ["a", "b"], dimensions: 2)
        try expect(embeddings.vectors == [[0.25, 0.5], [1, 2]] && embeddings.dimensions == 2, "embed")
        let ranking = try await client.rerank(settings, task: "rank", query: "q", documents: ["a", "b", "c"], topN: 2)
        try expect(ranking.results.first?.index == 2 || ranking.results.contains { $0.index == 2 }, "rerank")

        let info = try await client.modelInfo(provider: .openrouter, task: "embed")
        try expect(info.requestKinds == [.embedding] && info.pricing.prompt == Decimal(string: "0.00000002"), "modelInfo")
        let models = try await client.listModels(provider: .openrouter, kind: .embedding, privacy: .zdr)
        try expect(models.count == 1 && models[0].zdrAvailable, "listModels")

        let job = try await client.submitBatch(settings, task: "batch", requests: [
            BatchRequest(id: "invoice-1", messages: messages), BatchRequest(id: "invoice-2", messages: messages),
        ], schema: labelSchema)
        try expect(job.id == "batch_probe", "submitBatch")
        let status = try await client.batchStatus(settings, batchID: job.id)
        try expect(status.status == .completed && status.counts == BatchCounts(total: 2, completed: 1, failed: 1), "batchStatus")
        let page = try await client.batchResults(settings, batchID: job.id, schema: labelSchema, cursor: "cursor-1", limit: 100)
        try expect(page.results.count == 2 && !page.hasMore, "batchResults")
        try expect(try page.results[0].completion?.decode(Label.self) == label, "batch decode")
        try expect(page.results[1].completion == nil && page.results[1].error != nil, "batch item error")
        _ = try await client.cancelBatch(settings, batchID: job.id)
        try await client.deleteBatch(settings, batchID: job.id)

        let vercelSettings = try ConnectionSettings.fromMapping(["provider": "vercel", "credential_source": "environment"])
        try expect(vercelSettings == ConnectionSettings(provider: .vercel, credentialSource: .environment), "vercel fromMapping")
        try expect(try client.status(for: vercelSettings).keyAvailable, "vercel status")
        try await client.testConnection(vercelSettings)
        let vercelKeyStatus = try await client.keyStatus(vercelSettings)
        guard case let .accountCredits(credits) = vercelKeyStatus,
              credits.provider == .vercel && credits.balance == 12.5 && credits.totalUsed == 3.25
        else { throw ProbeFailure.failed("vercel keyStatus") }
        let vercelSummary = try await client.complete(vercelSettings, task: "summary", messages: messages)
        try expect(vercelSummary.provider == .vercel && vercelSummary.text == "Synthetic vercel summary.", "vercel completion")
        let vercelStructured = try await client.complete(vercelSettings, task: "labels", messages: messages, schema: labelSchema)
        try expect(try vercelStructured.decode(Label.self) == label, "vercel structured decode")
        let vercelEmbeddings = try await client.embed(vercelSettings, task: "embed", texts: ["a", "b"], dimensions: 2)
        try expect(vercelEmbeddings.provider == .vercel && vercelEmbeddings.dimensions == 2, "vercel embed")
        let vercelRanking = try await client.rerank(vercelSettings, task: "rank", query: "q", documents: ["a", "b", "c"], topN: 2)
        try expect(vercelRanking.provider == .vercel && vercelRanking.model == "example/vercel-rerank", "vercel rerank")
        let vercelInfo = try await client.modelInfo(provider: .vercel, task: "embed")
        try expect(vercelInfo.provider == .vercel && vercelInfo.requestKinds == [.embedding] && !vercelInfo.zdrAvailable, "vercel modelInfo")
        let vercelModels = try await client.listModels(provider: .vercel, kind: .embedding)
        try expect(vercelModels.count == 1 && vercelModels[0].model == vercelEmbedModel, "vercel listModels")
        let vercelZDR = try await client.listModels(provider: .vercel, kind: .embedding, privacy: .zdr)
        try expect(vercelZDR.isEmpty, "vercel zdr listModels")
        do {
            _ = try await client.decide(vercelSettings, task: "review", state: "s", questions: ["q": "Q?"])
            throw ProbeFailure.failed("vercel decide succeeded")
        } catch let error as CamlockError { try expect(error.code == .invalidRequest, "vercel decide error") }

        let requestySettings = try ConnectionSettings.fromMapping(["provider": "requesty", "credential_source": "environment"])
        try expect(requestySettings == ConnectionSettings(provider: .requesty, credentialSource: .environment), "requesty fromMapping")
        try expect(try client.status(for: requestySettings).keyAvailable, "requesty status")
        try await client.testConnection(requestySettings)
        let requestySummary = try await client.complete(requestySettings, task: "summary", messages: messages, reasoningEffort: .minimal)
        try expect(requestySummary.provider == .requesty && requestySummary.text == "Synthetic requesty summary.", "requesty completion")
        let requestyStructured = try await client.complete(requestySettings, task: "labels", messages: messages, schema: labelSchema)
        try expect(try requestyStructured.decode(Label.self) == label, "requesty structured decode")
        let requestyEmbeddings = try await client.embed(requestySettings, task: "embed", texts: ["a", "b"], dimensions: 2)
        try expect(requestyEmbeddings.provider == .requesty && requestyEmbeddings.dimensions == 2, "requesty embed")
        let requestyInfo = try await client.modelInfo(provider: .requesty, task: "embed")
        try expect(requestyInfo.provider == .requesty && requestyInfo.requestKinds == [.embedding] && !requestyInfo.zdrAvailable, "requesty modelInfo")
        try expect(requestyInfo.pricing.prompt == Decimal(string: "0.00000002"), "requesty pricing")
        let requestyModels = try await client.listModels(provider: .requesty, kind: .embedding)
        try expect(requestyModels.count == 1 && requestyModels[0].model == requestyEmbedModel, "requesty listModels")
        let requestyZDR = try await client.listModels(provider: .requesty, kind: .embedding, privacy: .zdr)
        try expect(requestyZDR.isEmpty, "requesty zdr listModels")
        do {
            _ = try await client.keyStatus(requestySettings)
            throw ProbeFailure.failed("requesty keyStatus succeeded")
        } catch let error as CamlockError { try expect(error.code == .invalidRequest, "requesty keyStatus error") }
        do {
            _ = try await client.rerank(requestySettings, task: "rank", query: "q", documents: ["a"])
            throw ProbeFailure.failed("requesty rerank succeeded")
        } catch let error as CamlockError { try expect(error.code == .invalidRequest, "requesty rerank error") }
        do {
            _ = try await client.decide(requestySettings, task: "review", state: "s", questions: ["q": "Q?"])
            throw ProbeFailure.failed("requesty decide succeeded")
        } catch let error as CamlockError { try expect(error.code == .invalidRequest, "requesty decide error") }
        try expect(transport.steps.filter { $0 == "GET /v1/models (requesty auth)" }.count == 1, "requesty auth models count")
        try expect(transport.steps.filter { $0 == "GET /v1/models (requesty public)" }.count == 2, "requesty public models count")
        try expect(transport.steps.count == 30, "request count \(transport.steps.count)")
        print("External Git consumer: settings, tasks, key stores, OpenRouter, Vercel AI Gateway and Requesty flows passed")
    }
}
'''

GIT_IDENTITY = [
    "-c", "user.name=Camlock Package QA", "-c", "user.email=package-qa@camlock.invalid",
    "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", "-c", "core.hooksPath=/dev/null",
    "-c", "core.excludesFile=/dev/null", "-c", "init.defaultBranch=main",
]
PACKAGE_FILES = [
    "Package.swift", "LICENSE", "README.md", "AGENTS.md",
    "swift/AGENTS.md", "swift/README.md", "swift/Justfile", "swift/.swiftformat", "swift/.swiftlint.yml",
    "swift/scripts/schema_differential_cases.json", "swift/scripts/check_schema_differential.py",
]
PACKAGE_ROOTS = ["swift/Sources", "swift/Tests", "spec/fixtures"]


def isolated_environment():
    inherited = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("GIT_") and key not in {"OPENROUTER_API_KEY", "AI_GATEWAY_API_KEY", "REQUESTY_API_KEY"}
    }
    return inherited | {
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_NOSYSTEM": "1",
        "CLANG_MODULE_CACHE_PATH": str(CACHE / "swiftpm/clang-modules"),
        "SWIFTPM_MODULECACHE_OVERRIDE": str(CACHE / "swiftpm/modules"),
        "TMPDIR": str(CACHE / "tmp"),
    }


def run(arguments, cwd, environment=None):
    result = subprocess.run(arguments, cwd=cwd, env=environment or isolated_environment(),
                            capture_output=True, text=True, timeout=1800, check=False)
    if result.returncode:
        raise RuntimeError(f"{arguments}: {result.returncode}\n{result.stdout}\n{result.stderr}")
    return result.stdout


def git(arguments, cwd):
    return run(["git", *GIT_IDENTITY, *arguments], cwd)


def source_files(*pathspecs):
    listed = run(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", *pathspecs],
                 ROOT, os.environ.copy())
    named = {Path(name) for name in listed.split("\0") if name}
    return sorted(path for path in named if (ROOT / path).is_file() and not (ROOT / path).is_symlink())


def committed_files(repository):
    listed = git(["ls-tree", "-r", "-z", "--name-only", "HEAD"], repository)
    return sorted(Path(name) for name in listed.split("\0") if name)


def snapshot_repository(files, destination):
    destination.mkdir()
    for path in files:
        (destination / path).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / path, destination / path)
    git(["init", "--quiet", str(destination)], destination.parent)
    git(["add", "--all"], destination)
    git(["commit", "--quiet", "--no-verify", "-m", "chore: snapshot package fixture"], destination)
    assert committed_files(destination) == files, set(committed_files(destination)) ^ set(files)
    git(["tag", "-a", f"v{VERSION}", "-m", f"Camlock {VERSION}"], destination)
    return git(["rev-parse", "HEAD"], destination).strip()


def swift(arguments, root, scratch):
    flags = ["--disable-sandbox"] if os.environ.get("CAMLOCK_SWIFT_DISABLE_SANDBOX") == "1" else []
    return run([
        "swift", *arguments, *flags, "--package-path", str(root), "--scratch-path", str(scratch),
        "--cache-path", str(CACHE / "swiftpm/cache"),
        "--config-path", str(CACHE / "swiftpm/configuration"),
        "--security-path", str(CACHE / "swiftpm/security"),
    ], root)


def package_files():
    files = source_files(*PACKAGE_FILES, *PACKAGE_ROOTS)
    assert {str(path) for path in files} >= set(PACKAGE_FILES), set(PACKAGE_FILES) - {str(p) for p in files}
    return files


def verify_manifest(package, scratch):
    manifest = json.loads(swift(["package", "dump-package"], package, scratch))
    assert manifest["toolsVersion"]["_version"] == "6.2.0"
    assert manifest["platforms"] == [{"options": [], "platformName": "macos", "version": "13.0"}]
    assert [{key: item[key] for key in ["name", "targets", "type"]}
            for item in manifest["products"]] == [{
        "name": "Camlock", "targets": ["Camlock"], "type": {"library": ["automatic"]},
    }]
    assert manifest["swiftLanguageVersions"] == ["6"]
    assert manifest["dependencies"] == []
    assert not (package / "Package.resolved").exists()


def main():
    (CACHE / "tmp").mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="swift-package-", dir=CACHE / "tmp") as temporary:
        qa = Path(temporary)
        archive = qa / "Camlock.tar.gz"
        files = package_files()
        hashes = {str(path): hashlib.sha256((ROOT / path).read_bytes()).hexdigest() for path in files}
        with tarfile.open(archive, "w:gz") as package:
            for path in files:
                package.add(ROOT / path, arcname=str(path), recursive=False)
        extracted = qa / "extracted"
        extracted.mkdir()
        with tarfile.open(archive) as package:
            assert sorted(package.getnames()) == sorted(hashes)
            assert all(member.isfile() for member in package.getmembers())
            package.extractall(extracted, filter="data")
        assert {str(path.relative_to(extracted)): hashlib.sha256(path.read_bytes()).hexdigest()
                for path in extracted.rglob("*") if path.is_file()} == hashes
        assert sorted((extracted / "spec/fixtures").glob("*.json"))
        assert not (extracted / "python").exists()
        verify_manifest(extracted, qa / "manifest-build")
        swift(["build", "-Xswiftc", "-warnings-as-errors"], extracted, qa / "archive-build")
        swift(["test", "-Xswiftc", "-warnings-as-errors"], extracted, qa / "archive-build")
        repository_files = source_files()
        snapshot = qa / "camlock"
        revision = snapshot_repository(repository_files, snapshot)
        consumer = qa / "consumer"
        (consumer / "Sources/Probe").mkdir(parents=True)
        (consumer / "Package.swift").write_text(
            '// swift-tools-version: 6.2\nimport PackageDescription\n'
            'let package = Package(name: "Probe", platforms: [.macOS(.v13)], dependencies: ['
            f'.package(url: "{snapshot.as_uri()}", exact: "{VERSION}")'
            '], targets: [.executableTarget(name: "Probe", dependencies: ['
            '.product(name: "Camlock", package: "camlock")])], swiftLanguageModes: [.v6])\n'
        )
        (consumer / "Sources/Probe/Probe.swift").write_text(CONSUMER)
        shutil.rmtree(snapshot / "swift/Sources")
        swift(["build", "-c", "release", "-Xswiftc", "-warnings-as-errors"], consumer, qa / "consumer-build")
        print(run([str(qa / "consumer-build/release/Probe")], consumer).strip())
        checkouts = list((qa / "consumer-build/checkouts").iterdir())
        package_checkout = next(path for path in checkouts if (path / "swift/Sources/Camlock").is_dir())
        assert committed_files(package_checkout) == repository_files
        assert git(["rev-parse", "HEAD"], package_checkout).strip() == revision
        print(f"Swift package QA: {len(files)} Swift package files archived and verified; manifest has no "
              "dependencies; the extracted archive builds and tests without python/; an external SwiftPM "
              f"consumer pinned to v{VERSION} of a {len(repository_files)}-file Git snapshot exercised the public API")
    assert not qa.exists(), "package QA temporary files were retained"


if __name__ == "__main__":
    main()
