import { CamlockError, ErrorCode } from '../../errors.js';
import {
  isStrictJsonArray,
  isStrictJsonObject,
  parseStrictJson,
  type StrictJsonObject,
  type StrictJsonValue,
} from '../json.js';
import { DRAFT_2020_12_META_SCHEMAS } from './meta-schemas.js';
import {
  pointerArrayIndex,
  pointerSegments,
  resolveURI,
  splitFragment,
  strippingTrailingHashes,
  unescapePointerSegment,
} from './uri.js';

export const DRAFT_2020_12_SCHEMA_URI = 'https://json-schema.org/draft/2020-12/schema';

const IN_VALUE: ReadonlySet<string> = new Set([
  'additionalProperties',
  'contains',
  'contentSchema',
  'else',
  'if',
  'items',
  'not',
  'propertyNames',
  'then',
  'unevaluatedItems',
  'unevaluatedProperties',
]);
const IN_SUBARRAY: ReadonlySet<string> = new Set(['allOf', 'anyOf', 'oneOf', 'prefixItems']);
const IN_SUBVALUES: ReadonlySet<string> = new Set([
  '$defs',
  'definitions',
  'dependentSchemas',
  'patternProperties',
  'properties',
]);

export function invalidSchema(): CamlockError {
  return new CamlockError(ErrorCode.INVALID_SCHEMA);
}

export function subresources(object: StrictJsonObject): StrictJsonValue[] {
  const children: StrictJsonValue[] = [];
  for (const [key, value] of object.entries) {
    if (IN_VALUE.has(key)) {
      children.push(value);
    } else if (IN_SUBARRAY.has(key) && isStrictJsonArray(value)) {
      for (const item of value) children.push(item);
    } else if (IN_SUBVALUES.has(key) && isStrictJsonObject(value)) {
      for (const member of value.entries.values()) children.push(member);
    }
  }
  return children;
}

function entersSubresource(steps: readonly (string | null)[]): boolean {
  let index = 0;
  while (index < steps.length) {
    const key = steps[index];
    if (key === null || key === undefined) return false;
    if (IN_VALUE.has(key)) {
      index += 1;
    } else if ((IN_SUBARRAY.has(key) || IN_SUBVALUES.has(key)) && index + 1 < steps.length) {
      index += 2;
    } else {
      return false;
    }
  }
  return true;
}

export function objectMember(value: StrictJsonValue, key: string): StrictJsonValue | undefined {
  return isStrictJsonObject(value) ? value.entries.get(key) : undefined;
}

export function schemaID(value: StrictJsonValue): string | null {
  const id = objectMember(value, '$id');
  return typeof id === 'string' ? strippingTrailingHashes(id) : null;
}

export function subresourceBase(value: StrictJsonValue, base: string): string {
  const id = schemaID(value);
  return id === null ? base : resolveURI(id, base);
}

export class DynamicScope {
  constructor(
    readonly uri: string,
    readonly parent: DynamicScope | null,
  ) {}
}

export interface ResolvedSchema {
  readonly contents: StrictJsonValue;
  readonly base: string;
  readonly scope: DynamicScope | null;
}

interface Anchor {
  readonly contents: StrictJsonValue;
  readonly isDynamic: boolean;
}

let metaSchemaRegistry: SchemaRegistry | null = null;

export class SchemaRegistry {
  readonly #resources: Map<string, StrictJsonValue>;
  readonly #anchors: Map<string, Map<string, Anchor>>;

  private constructor(
    resources: Map<string, StrictJsonValue>,
    anchors: Map<string, Map<string, Anchor>>,
  ) {
    this.#resources = resources;
    this.#anchors = anchors;
  }

  static metaSchemas(): SchemaRegistry {
    if (metaSchemaRegistry === null) {
      const registry = new SchemaRegistry(new Map(), new Map());
      for (const [uri, text] of DRAFT_2020_12_META_SCHEMAS) {
        registry.#register(parseStrictJson(text), uri);
      }
      metaSchemaRegistry = registry;
    }
    return metaSchemaRegistry;
  }

  static metaSchema(): StrictJsonValue {
    return SchemaRegistry.metaSchemas().#resources.get(DRAFT_2020_12_SCHEMA_URI) ?? false;
  }

  registering(contents: StrictJsonValue, uri: string): SchemaRegistry {
    const anchors = new Map<string, Map<string, Anchor>>();
    for (const [key, names] of this.#anchors) anchors.set(key, new Map(names));
    const registry = new SchemaRegistry(new Map(this.#resources), anchors);
    registry.#register(contents, uri);
    return registry;
  }

  #register(contents: StrictJsonValue, rootURI: string): void {
    this.#resources.set(rootURI, contents);
    const pending: [StrictJsonValue, string][] = [[contents, rootURI]];
    for (let item = pending.pop(); item !== undefined; item = pending.pop()) {
      const [value, parentURI] = item;
      if (!isStrictJsonObject(value)) continue;
      let uri = parentURI;
      const id = schemaID(value);
      if (id !== null) {
        uri = resolveURI(id, uri);
        this.#resources.set(uri, value);
      }
      for (const [keyword, isDynamic] of [
        ['$anchor', false],
        ['$dynamicAnchor', true],
      ] as const) {
        const name = value.entries.get(keyword);
        if (typeof name === 'string') this.#setAnchor(uri, name, { contents: value, isDynamic });
      }
      for (const child of subresources(value)) pending.push([child, uri]);
    }
  }

  #setAnchor(uri: string, name: string, anchor: Anchor): void {
    let names = this.#anchors.get(uri);
    if (names === undefined) {
      names = new Map();
      this.#anchors.set(uri, names);
    }
    names.set(name, anchor);
  }

  lookup(reference: string, base: string, scope: DynamicScope | null): ResolvedSchema {
    let uri: string;
    let fragment: string;
    if (reference.startsWith('#')) {
      uri = base;
      fragment = reference.slice(1);
    } else {
      ({ uri, fragment } = splitFragment(resolveURI(reference, base)));
    }
    const resource = this.#resources.get(uri);
    if (resource === undefined) throw invalidSchema();
    const pushes = base !== '' && (scope === null || uri !== base);
    const nextScope = pushes ? new DynamicScope(base, scope) : scope;
    if (fragment.startsWith('/')) return this.#resolvePointer(fragment, resource, uri, nextScope);
    if (fragment !== '') return this.#resolveAnchor(fragment, uri, nextScope);
    return { contents: resource, base: uri, scope: nextScope };
  }

  #resolvePointer(
    pointer: string,
    resource: StrictJsonValue,
    uri: string,
    scope: DynamicScope | null,
  ): ResolvedSchema {
    const segments = pointerSegments(pointer);
    if (segments === null) throw invalidSchema();
    let contents = resource;
    let base = uri;
    let steps: (string | null)[] = [];
    for (const segment of segments) {
      if (isStrictJsonArray(contents)) {
        const index = pointerArrayIndex(segment);
        const item = index === null ? undefined : contents[index];
        if (item === undefined) throw invalidSchema();
        contents = item;
        steps.push(null);
      } else if (isStrictJsonObject(contents)) {
        const key = unescapePointerSegment(segment);
        const value = contents.entries.get(key);
        if (value === undefined) throw invalidSchema();
        contents = value;
        steps.push(key);
      } else {
        throw invalidSchema();
      }
      if (entersSubresource(steps)) {
        const id = schemaID(contents);
        if (id !== null) {
          base = resolveURI(id, base);
          steps = [];
        }
      }
    }
    return { contents, base, scope };
  }

  #resolveAnchor(name: string, uri: string, scope: DynamicScope | null): ResolvedSchema {
    const anchor = this.#anchors.get(uri)?.get(name);
    if (anchor === undefined) throw invalidSchema();
    if (!anchor.isDynamic) return { contents: anchor.contents, base: uri, scope };
    let target = anchor.contents;
    for (let node = scope; node !== null; node = node.parent) {
      const found = this.#anchors.get(node.uri)?.get(name);
      if (found !== undefined) {
        if (found.isDynamic) target = found.contents;
      } else if (!this.#resources.has(node.uri)) {
        throw invalidSchema();
      }
    }
    return { contents: target, base: subresourceBase(target, uri), scope };
  }
}
