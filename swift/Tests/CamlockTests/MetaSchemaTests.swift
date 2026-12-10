@testable import Camlock
import Foundation
import Testing

private let metaSchemaURIs = [
    "https://json-schema.org/draft/2020-12/schema",
    "https://json-schema.org/draft/2020-12/meta/core",
    "https://json-schema.org/draft/2020-12/meta/applicator",
    "https://json-schema.org/draft/2020-12/meta/unevaluated",
    "https://json-schema.org/draft/2020-12/meta/validation",
    "https://json-schema.org/draft/2020-12/meta/meta-data",
    "https://json-schema.org/draft/2020-12/meta/format-annotation",
    "https://json-schema.org/draft/2020-12/meta/format-assertion",
    "https://json-schema.org/draft/2020-12/meta/content",
]

struct MetaSchemaTests {
    @Test func embeddedMetaSchemasAreValidJSONObjects() throws {
        #expect(Set(draft202012MetaSchemas.keys) == Set(metaSchemaURIs))
        for uri in metaSchemaURIs {
            let text = try #require(draft202012MetaSchemas[uri])
            let object = try JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any]
            #expect(object?.isEmpty == false)
            #expect(object?["$id"] as? String == uri)
        }
    }
}
