let draft202012SchemaURI = "https://json-schema.org/draft/2020-12/schema"

enum SchemaKeywords {
    static let inValue: Set<ExactString> = exactSet(
        "additionalProperties", "contains", "contentSchema", "else", "if", "items", "not", "propertyNames", "then",
        "unevaluatedItems", "unevaluatedProperties",
    )
    static let inSubarray: Set<ExactString> = exactSet("allOf", "anyOf", "oneOf", "prefixItems")
    static let inSubvalues: Set<ExactString> = exactSet(
        "$defs", "definitions", "dependentSchemas", "patternProperties", "properties",
    )

    static func subresources(of object: JSONObject) -> [JSONValue] {
        var children: [JSONValue] = []
        for entry in object.entries {
            let key = ExactString(entry.key)
            if inValue.contains(key) {
                children.append(entry.value)
            } else if inSubarray.contains(key), let items = entry.value.arrayValue {
                children.append(contentsOf: items)
            } else if inSubvalues.contains(key), let members = entry.value.objectValue {
                children.append(contentsOf: members.entries.map(\.value))
            }
        }
        return children
    }

    static func entersSubresource(_ steps: [String?]) -> Bool {
        var index = 0
        while index < steps.count {
            guard let key = steps[index].map(ExactString.init) else {
                return false
            }
            if inValue.contains(key) {
                index += 1
            } else if inSubarray.contains(key) || inSubvalues.contains(key), index + 1 < steps.count {
                index += 2
            } else {
                return false
            }
        }
        return true
    }

    private static func exactSet(_ names: String...) -> Set<ExactString> {
        Set(names.map(ExactString.init))
    }
}

func schemaID(of value: JSONValue) -> String? {
    value.objectValue?["$id"]?.stringValue.map(strippingTrailingHashes)
}

func subresourceBase(of value: JSONValue, base: String) -> String {
    schemaID(of: value).map { resolveURI($0, against: base) } ?? base
}

final class DynamicScope: Sendable {
    let uri: String
    let parent: DynamicScope?

    init(uri: String, parent: DynamicScope?) {
        self.uri = uri
        self.parent = parent
    }
}

struct ResolvedSchema {
    let contents: JSONValue
    let base: String
    let scope: DynamicScope?
}

struct SchemaRegistry: Sendable {
    private struct AnchorKey: Sendable, Hashable {
        let uri: ExactString
        let name: ExactString
    }

    private struct Anchor: Sendable {
        let contents: JSONValue
        let isDynamic: Bool
    }

    private var resources: [ExactString: JSONValue] = [:]
    private var anchors: [AnchorKey: Anchor] = [:]

    static let metaSchemas: SchemaRegistry = {
        var registry = SchemaRegistry()
        for (uri, text) in draft202012MetaSchemas {
            if let contents = try? JSONCodec.decode(text: text) {
                registry.register(contents, uri: uri)
            }
        }
        return registry
    }()

    static var metaSchema: JSONValue {
        metaSchemas.resources[ExactString(draft202012SchemaURI)] ?? false
    }

    mutating func register(_ contents: JSONValue, uri rootURI: String) {
        resources[ExactString(rootURI)] = contents
        var pending = [(contents, rootURI)]
        while let (value, parentURI) = pending.popLast() {
            guard let object = value.objectValue else {
                continue
            }
            var uri = parentURI
            if let id = schemaID(of: value) {
                uri = resolveURI(id, against: uri)
                resources[ExactString(uri)] = value
            }
            for (keyword, isDynamic) in [("$anchor", false), ("$dynamicAnchor", true)] {
                if let name = object[keyword]?.stringValue {
                    anchors[AnchorKey(uri: ExactString(uri), name: ExactString(name))] =
                        Anchor(contents: value, isDynamic: isDynamic)
                }
            }
            pending.append(contentsOf: SchemaKeywords.subresources(of: object).map { ($0, uri) })
        }
    }

    func lookup(_ reference: String, base: String, scope: DynamicScope?) throws -> ResolvedSchema {
        let uri: String
        let fragment: String
        if reference.unicodeScalars.first == "#" {
            uri = base
            fragment = makeString(reference.unicodeScalars.dropFirst())
        } else {
            (uri, fragment) = splitFragment(resolveURI(reference, against: base))
        }
        guard let resource = resources[ExactString(uri)] else {
            throw CamlockError(.invalidSchema)
        }
        let pushes = !base.isEmpty && (scope == nil || !exactEqual(uri, base))
        let scope = pushes ? DynamicScope(uri: base, parent: scope) : scope
        if fragment.unicodeScalars.first == "/" {
            return try resolvePointer(fragment, in: resource, uri: uri, scope: scope)
        }
        if !fragment.isEmpty {
            return try resolveAnchor(fragment, uri: uri, scope: scope)
        }
        return ResolvedSchema(contents: resource, base: uri, scope: scope)
    }

    private func resolvePointer(
        _ pointer: String, in resource: JSONValue, uri: String, scope: DynamicScope?,
    ) throws -> ResolvedSchema {
        guard let segments = JSONPointer.segments(pointer) else {
            throw CamlockError(.invalidSchema)
        }
        var contents = resource
        var base = uri
        var steps: [String?] = []
        for segment in segments {
            switch contents {
            case let .array(items):
                guard let index = JSONPointer.arrayIndex(segment), index < items.count else {
                    throw CamlockError(.invalidSchema)
                }
                contents = items[index]
                steps.append(nil)
            case let .object(object):
                let key = JSONPointer.unescaped(segment)
                guard let value = object[key] else {
                    throw CamlockError(.invalidSchema)
                }
                contents = value
                steps.append(key)
            default:
                throw CamlockError(.invalidSchema)
            }
            if SchemaKeywords.entersSubresource(steps), let id = schemaID(of: contents) {
                base = resolveURI(id, against: base)
                steps = []
            }
        }
        return ResolvedSchema(contents: contents, base: base, scope: scope)
    }

    private func resolveAnchor(_ name: String, uri: String, scope: DynamicScope?) throws -> ResolvedSchema {
        let exactName = ExactString(name)
        guard let anchor = anchors[AnchorKey(uri: ExactString(uri), name: exactName)] else {
            throw CamlockError(.invalidSchema)
        }
        guard anchor.isDynamic else {
            return ResolvedSchema(contents: anchor.contents, base: uri, scope: scope)
        }
        var target = anchor.contents
        var node = scope
        while let current = node {
            let key = AnchorKey(uri: ExactString(current.uri), name: exactName)
            if let found = anchors[key] {
                if found.isDynamic {
                    target = found.contents
                }
            } else if resources[key.uri] == nil {
                throw CamlockError(.invalidSchema)
            }
            node = current.parent
        }
        return ResolvedSchema(contents: target, base: subresourceBase(of: target, base: uri), scope: scope)
    }
}
