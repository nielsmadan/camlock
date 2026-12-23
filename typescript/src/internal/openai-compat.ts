import type {
  AbortSignalLike,
  Completion,
  JSONObject,
  Message,
  Provider,
  RankedDocument,
  ReasoningEffort,
  Usage,
} from '../contracts.js';
import { CamlockError, ErrorCode } from '../errors.js';
import { ExactDecimal } from './decimal.js';
import { decodeBase64, littleEndianFloat32s } from './http.js';
import type { StrictJsonObject, StrictJsonValue } from './json.js';
import {
  arrayValue,
  finiteFloat,
  integerValue,
  invalidResponse,
  isPresent,
  isTruthy,
  jsonInteger,
  jsonObject,
  member,
  nonblankString,
  nonnegativeFloat,
  nonnegativeInt,
  objectValue,
  stringValue,
  type Json,
  type ProviderErrorMapper,
} from './provider-http.js';
import type { PreparedSchema, ValidationLimits } from './schema/index.js';
import { copyString, isBlank } from './text.js';

export function loadSchema(): Promise<typeof import('./schema/index.js')> {
  return import('./schema/index.js');
}

export function responseModel(result: StrictJsonObject, status: number): string {
  const model = nonblankString(member(result, 'model'));
  if (model === null) throw invalidResponse(status);
  return model;
}

export function usage(
  result: StrictJsonObject,
  promptField: string,
  completionField: string | null,
): Usage | null {
  const fields = objectValue(member(result, 'usage'));
  if (fields === null) return null;
  let completion: number | null = null;
  let reasoning: number | null = null;
  if (completionField !== null) {
    completion = nonnegativeInt(member(fields, completionField));
    const details = objectValue(member(fields, `${completionField}_details`));
    reasoning = nonnegativeInt(member(details, 'reasoning_tokens'));
  }
  return Object.freeze({
    promptTokens: nonnegativeInt(member(fields, promptField)),
    completionTokens: completion,
    reasoningTokens: reasoning,
    cost: nonnegativeFloat(member(fields, 'cost')),
  });
}

export function completionUsage(result: StrictJsonObject): Usage | null {
  return usage(result, 'prompt_tokens', 'completion_tokens');
}

export function price(value: Json): string | null {
  const text = stringValue(value);
  return text === null ? null : ExactDecimal.validatePriceString(text);
}

function messagePayload(messages: readonly Message[]): StrictJsonValue {
  return messages.map((message) =>
    jsonObject([
      ['role', message.role],
      ['content', message.content],
    ]),
  );
}

export function completionBody(
  model: string,
  messages: readonly Message[],
  schema: PreparedSchema | null,
  reasoningEffort: ReasoningEffort | null,
  maxTokens: number | null,
): [string, StrictJsonValue][] {
  const body: [string, StrictJsonValue][] = [
    ['model', model],
    ['messages', messagePayload(messages)],
    ['stream', false],
  ];
  if (reasoningEffort !== null) body.push(['reasoning', jsonObject([['effort', reasoningEffort]])]);
  if (maxTokens !== null) body.push(['max_tokens', jsonInteger(maxTokens)]);
  if (schema !== null) {
    const format = jsonObject([
      ['name', 'camlock_response'],
      ['strict', true],
      ['schema', schema.wire],
    ]);
    body.push([
      'response_format',
      jsonObject([
        ['type', 'json_schema'],
        ['json_schema', format],
      ]),
    ]);
  }
  return body;
}

function checkFinish(choice: StrictJsonObject, status: number): void {
  const finish = member(choice, 'finish_reason');
  if (finish === 'error') throw new CamlockError(ErrorCode.PROVIDER_ERROR, { statusCode: status });
  if (
    finish === 'content_filter' ||
    isTruthy(member(objectValue(member(choice, 'message')), 'refusal'))
  ) {
    throw new CamlockError(ErrorCode.CONTENT_FILTERED, { statusCode: status });
  }
  if (isPresent(finish) && typeof finish !== 'string') throw invalidResponse(status);
  if (finish !== 'stop') {
    throw new CamlockError(ErrorCode.INCOMPLETE_RESPONSE, { statusCode: status });
  }
}

export function completionFields(
  result: StrictJsonObject,
  status: number,
  errorMapper: ProviderErrorMapper,
): { readonly model: string; readonly text: string } {
  const choices = arrayValue(member(result, 'choices'));
  const objects = choices?.map(objectValue) ?? [];
  const first = objects[0];
  if (first === undefined || first === null || objects.some((choice) => choice === null)) {
    throw invalidResponse(status);
  }
  for (const choice of objects) {
    const error = member(choice, 'error');
    if (isPresent(error)) throw errorMapper(status, error);
  }
  checkFinish(first, status);
  const model = responseModel(result, status);
  const message = objectValue(member(first, 'message'));
  if (message === null) throw invalidResponse(status);
  const content = member(message, 'content');
  if (isPresent(content) && typeof content !== 'string') throw invalidResponse(status);
  if (
    typeof content !== 'string' ||
    isBlank(content) ||
    isTruthy(member(message, 'tool_calls')) ||
    isTruthy(member(message, 'function_call'))
  ) {
    throw new CamlockError(ErrorCode.INCOMPLETE_RESPONSE, { statusCode: status });
  }
  return { model, text: copyString(content) };
}

export async function completionResult(
  provider: Provider,
  result: StrictJsonObject,
  schema: PreparedSchema | null,
  status: number,
  errorMapper: ProviderErrorMapper,
  signal?: AbortSignalLike,
  limits?: ValidationLimits,
): Promise<Completion> {
  const { model, text } = completionFields(result, status, errorMapper);
  let parsed: JSONObject | null = null;
  if (schema !== null) {
    const { validateStructuredOutput } = await loadSchema();
    parsed = validateStructuredOutput(text, schema, status, signal, limits);
  }
  return Object.freeze({
    provider,
    model,
    text,
    parsed,
    usage: completionUsage(result),
  });
}

function vector(value: Json, status: number): readonly number[] {
  let numbers: (number | null)[];
  if (typeof value === 'string') {
    const raw = decodeBase64(value);
    if (raw === null || raw.byteLength === 0 || raw.byteLength % 4 !== 0) {
      throw invalidResponse(status);
    }
    numbers = littleEndianFloat32s(raw);
  } else {
    numbers = arrayValue(value)?.map(finiteFloat) ?? [];
  }
  const values: number[] = [];
  for (const number of numbers) {
    if (number === null) throw invalidResponse(status);
    values.push(number);
  }
  if (values.length === 0) throw invalidResponse(status);
  return Object.freeze(values);
}

export function embeddingVectors(
  value: Json,
  count: number,
  dimensions: number | null,
  status: number,
): readonly (readonly number[])[] {
  const data = arrayValue(value);
  if (data === null || data.length !== count) throw invalidResponse(status);
  const indexed = objectValue(data[0])?.entries.has('index') === true;
  const vectors = new Array<readonly number[]>(count);
  for (const [position, item] of data.entries()) {
    const object = objectValue(item);
    if (object === null || object.entries.has('index') !== indexed) throw invalidResponse(status);
    const index = indexed ? integerValue(member(object, 'index')) : position;
    if (index === null || index < 0 || index >= count || vectors[index] !== undefined) {
      throw invalidResponse(status);
    }
    vectors[index] = vector(member(object, 'embedding'), status);
  }
  const length = vectors[0]?.length ?? 0;
  if (
    vectors.some((entry) => entry.length !== length) ||
    (dimensions !== null && dimensions !== length)
  ) {
    throw invalidResponse(status);
  }
  return Object.freeze(vectors);
}

export function rankedDocuments(
  value: Json,
  count: number,
  limit: number,
  status: number,
): readonly RankedDocument[] {
  const results = arrayValue(value);
  if (results === null || results.length === 0 || results.length > limit) {
    throw invalidResponse(status);
  }
  const seen = new Set<number>();
  const ranked: RankedDocument[] = [];
  for (const item of results) {
    const object = objectValue(item);
    const index = integerValue(member(object, 'index'));
    const score = finiteFloat(member(object, 'relevance_score'));
    if (index === null || index < 0 || index >= count || seen.has(index) || score === null) {
      throw invalidResponse(status);
    }
    seen.add(index);
    ranked.push(Object.freeze({ index, relevanceScore: score }));
  }
  ranked.sort((left, right) =>
    left.relevanceScore > right.relevanceScore
      ? -1
      : left.relevanceScore < right.relevanceScore
        ? 1
        : 0,
  );
  return Object.freeze(ranked);
}
