typealias DecimalComparison = (ExactDecimal, ExactDecimal) -> Bool

func schemaDecimal(_ value: JSONValue) throws -> ExactDecimal {
    guard let number = value.numberValue, let decimal = ExactDecimal(number) else {
        throw CamlockError(.invalidSchema)
    }
    return decimal
}

private func schemaArray(_ value: JSONValue) throws -> [JSONValue] {
    guard let items = value.arrayValue else {
        throw CamlockError(.invalidSchema)
    }
    return items
}

private func schemaObject(_ value: JSONValue) throws -> JSONObject {
    guard let object = value.objectValue else {
        throw CamlockError(.invalidSchema)
    }
    return object
}

private func schemaStrings(_ value: JSONValue) throws -> [String] {
    try schemaArray(value).map { item in
        guard let text = item.stringValue else {
            throw CamlockError(.invalidSchema)
        }
        return text
    }
}

private func hasSchemaType(_ instance: JSONValue, _ name: SchemaTypeName) -> Bool {
    switch (name, instance) {
    case (.null, .null), (.boolean, .bool), (.object, .object), (.array, .array), (.string, .string),
         (.number, .number):
        true
    case let (.integer, .number(number)):
        ExactDecimal(number)?.isInteger ?? false
    default:
        false
    }
}

extension SchemaEvaluator {
    func applyType(_ frame: KeywordFrame, _ value: JSONValue) throws -> Bool {
        let names = try value.stringValue.map { [$0] } ?? schemaStrings(value)
        let types = try names.map { name in
            guard let type = exactCase(name, of: SchemaTypeName.self) else {
                throw CamlockError(.invalidSchema)
            }
            return type
        }
        return types.contains { hasSchemaType(frame.instance, $0) }
    }

    func applyEnum(_ frame: KeywordFrame, _ value: JSONValue) throws -> Bool {
        try schemaArray(value).contains { schemaValuesEqual($0, frame.instance) }
    }

    func applyNumber(_ frame: KeywordFrame, _ value: JSONValue, _ holds: DecimalComparison) throws -> Bool {
        guard let number = frame.instance.numberValue else {
            return true
        }
        guard let actual = ExactDecimal(number) else {
            throw CamlockError(.invalidSchema)
        }
        return try holds(actual, schemaDecimal(value))
    }

    func applyLength(_ frame: KeywordFrame, _ value: JSONValue, _ holds: DecimalComparison) throws -> Bool {
        guard let text = frame.instance.stringValue else {
            return true
        }
        return try holds(ExactDecimal(integer: text.unicodeScalars.count), schemaDecimal(value))
    }

    func applyPattern(_ frame: KeywordFrame, _ value: JSONValue) throws -> Bool {
        guard let text = frame.instance.stringValue else {
            return true
        }
        guard let pattern = value.stringValue else {
            throw CamlockError(.invalidSchema)
        }
        return try regexes.regex(pattern).matches(in: text, budget: budget)
    }

    func applyFormat(_ frame: KeywordFrame, _ value: JSONValue) -> Bool {
        guard assertsRegexFormat, let format = value.stringValue, exactEqual(format, "regex"),
              let text = frame.instance.stringValue
        else {
            return true
        }
        return regexes.compiles(text)
    }

    func applyItemCount(_ frame: KeywordFrame, _ value: JSONValue, _ holds: DecimalComparison) throws -> Bool {
        guard let items = frame.instance.arrayValue else {
            return true
        }
        return try holds(ExactDecimal(integer: items.count), schemaDecimal(value))
    }

    func applyPropertyCount(_ frame: KeywordFrame, _ value: JSONValue, _ holds: DecimalComparison) throws -> Bool {
        guard let object = frame.instance.objectValue else {
            return true
        }
        return try holds(ExactDecimal(integer: object.count), schemaDecimal(value))
    }

    func applyUniqueItems(_ frame: KeywordFrame, _ value: JSONValue) throws -> Bool {
        guard value.boolValue == true, let items = frame.instance.arrayValue else {
            return true
        }
        var buckets: [Int: [Int]] = [:]
        for (index, item) in items.enumerated() {
            if index.isMultiple(of: 256) {
                try budget.check()
            }
            let key = shallowSchemaHash(item)
            for (position, earlier) in buckets[key, default: []].enumerated() {
                if position.isMultiple(of: 256) {
                    try budget.check()
                }
                if schemaValuesEqual(items[earlier], item) {
                    return false
                }
            }
            buckets[key, default: []].append(index)
        }
        return true
    }

    func applyPrefixItems(_ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations) throws
        -> Bool
    {
        guard let items = frame.instance.arrayValue else {
            return true
        }
        let schemas = try schemaArray(value)
        for (item, schema) in zip(items, schemas) where try descend(item, schema, frame) == nil {
            return false
        }
        annotations.prefixItems = max(annotations.prefixItems, schemas.count)
        return true
    }

    func applyItems(_ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations) throws -> Bool {
        guard let items = frame.instance.arrayValue else {
            return true
        }
        let prefix = try frame.schema["prefixItems"].map(schemaArray)?.count ?? 0
        for item in items.dropFirst(prefix) where try descend(item, value, frame) == nil {
            return false
        }
        annotations.allItems = true
        return true
    }

    func applyContains(_ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations) throws
        -> Bool
    {
        guard let items = frame.instance.arrayValue else {
            return true
        }
        let minimum = try frame.schema["minContains"].map(schemaDecimal) ?? ExactDecimal(integer: 1)
        let maximum = try frame.schema["maxContains"].map(schemaDecimal) ?? ExactDecimal(integer: items.count)
        var matches = 0
        for (index, item) in items.enumerated() where try descend(item, value, frame) != nil {
            matches += 1
            annotations.items.insert(index)
            if ExactDecimal(integer: matches) > maximum {
                return false
            }
        }
        return ExactDecimal(integer: matches) >= minimum
    }

    func applyProperties(_ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations) throws
        -> Bool
    {
        guard let object = frame.instance.objectValue else {
            return true
        }
        for entry in try schemaObject(value).entries {
            guard let member = object[entry.key] else {
                continue
            }
            guard try descend(member, entry.value, frame) != nil else {
                return false
            }
            annotations.properties.insert(ExactString(entry.key))
        }
        return true
    }

    func applyPatternProperties(
        _ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations,
    ) throws -> Bool {
        guard let object = frame.instance.objectValue else {
            return true
        }
        for pattern in try schemaObject(value).entries {
            let regex = try regexes.regex(pattern.key)
            for member in object.entries where try regex.matches(in: member.key, budget: budget) {
                guard try descend(member.value, pattern.value, frame) != nil else {
                    return false
                }
                annotations.properties.insert(ExactString(member.key))
            }
        }
        return true
    }

    func applyAdditionalProperties(
        _ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations,
    ) throws -> Bool {
        guard let object = frame.instance.objectValue else {
            return true
        }
        let named = try frame.schema["properties"].map(schemaObject)
        let patterns = try frame.schema["patternProperties"].map(schemaObject)?.entries
            .map { try regexes.regex($0.key) } ?? []
        for member in object.entries where named?.containsExactKey(member.key) != true {
            guard try !patterns.contains(where: { try $0.matches(in: member.key, budget: budget) }) else {
                continue
            }
            guard try descend(member.value, value, frame) != nil else {
                return false
            }
            annotations.properties.insert(ExactString(member.key))
        }
        return true
    }

    func applyPropertyNames(_ frame: KeywordFrame, _ value: JSONValue) throws -> Bool {
        guard let object = frame.instance.objectValue else {
            return true
        }
        return try !object.entries.contains { try descend(.string($0.key), value, frame) == nil }
    }

    func applyRequired(_ frame: KeywordFrame, _ value: JSONValue) throws -> Bool {
        guard let object = frame.instance.objectValue else {
            return true
        }
        return try schemaStrings(value).allSatisfy(object.containsExactKey)
    }

    func applyDependentRequired(_ frame: KeywordFrame, _ value: JSONValue) throws -> Bool {
        guard let object = frame.instance.objectValue else {
            return true
        }
        for entry in try schemaObject(value).entries where object.containsExactKey(entry.key) {
            guard try schemaStrings(entry.value).allSatisfy(object.containsExactKey) else {
                return false
            }
        }
        return true
    }

    func applyDependentSchemas(
        _ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations,
    ) throws -> Bool {
        guard let object = frame.instance.objectValue else {
            return true
        }
        for entry in try schemaObject(value).entries where object.containsExactKey(entry.key) {
            guard let result = try descend(frame.instance, entry.value, frame, collect: frame.collect) else {
                return false
            }
            annotations.merge(result)
        }
        return true
    }

    func applyAllOf(_ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations) throws -> Bool {
        for schema in try schemaArray(value) {
            guard let result = try descend(frame.instance, schema, frame, collect: frame.collect) else {
                return false
            }
            annotations.merge(result)
        }
        return true
    }

    func applyAnyOf(_ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations) throws -> Bool {
        var matched = false
        for schema in try schemaArray(value) {
            guard let result = try descend(frame.instance, schema, frame, collect: frame.collect) else {
                continue
            }
            matched = true
            annotations.merge(result)
            if !frame.collect {
                break
            }
        }
        return matched
    }

    func applyOneOf(_ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations) throws -> Bool {
        var match: SchemaAnnotations?
        for schema in try schemaArray(value) {
            guard let result = try descend(frame.instance, schema, frame, collect: frame.collect) else {
                continue
            }
            guard match == nil else {
                return false
            }
            match = result
        }
        guard let match else {
            return false
        }
        annotations.merge(match)
        return true
    }

    func applyIf(_ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations) throws -> Bool {
        let branch: JSONValue?
        if let result = try descend(frame.instance, value, frame, collect: frame.collect) {
            annotations.merge(result)
            branch = frame.schema["then"]
        } else {
            branch = frame.schema["else"]
        }
        guard let branch else {
            return true
        }
        guard let result = try descend(frame.instance, branch, frame, collect: frame.collect) else {
            return false
        }
        annotations.merge(result)
        return true
    }

    func applyUnevaluatedItems(
        _ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations,
    ) throws -> Bool {
        guard let items = frame.instance.arrayValue else {
            return true
        }
        for (index, item) in items.enumerated() where !annotations.evaluatedItem(index) {
            guard try descend(item, value, frame) != nil else {
                return false
            }
        }
        annotations.allItems = true
        return true
    }

    func applyUnevaluatedProperties(
        _ frame: KeywordFrame, _ value: JSONValue, _ annotations: inout SchemaAnnotations,
    ) throws -> Bool {
        guard let object = frame.instance.objectValue else {
            return true
        }
        for member in object.entries where !annotations.properties.contains(ExactString(member.key)) {
            guard try descend(member.value, value, frame) != nil else {
                return false
            }
        }
        annotations.properties.formUnion(object.entries.map { ExactString($0.key) })
        return true
    }
}

private enum SchemaTypeName: String, CaseIterable {
    case null
    case boolean
    case object
    case array
    case string
    case number
    case integer
}
