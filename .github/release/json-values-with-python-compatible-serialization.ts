export type JsonValue =
	| null
	| boolean
	| number
	| string
	| readonly JsonValue[]
	| { readonly [key: string]: JsonValue };

export type JsonObject = { readonly [key: string]: JsonValue };

export function parseJsonTextIntoUnknownValue(text: string): unknown {
	const parsed: unknown = JSON.parse(text);
	return parsed;
}

export function isJsonObjectRecord(value: unknown): value is Readonly<Record<string, unknown>> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function requireJsonObjectRecord(
	value: unknown,
	description: string,
): Readonly<Record<string, unknown>> {
	if (!isJsonObjectRecord(value)) {
		throw new TypeError(`${description} is not a JSON object`);
	}
	return value;
}

export function isArrayOfUnknownValues(value: unknown): value is readonly unknown[] {
	return Array.isArray(value);
}

export function requireJsonArray(value: unknown, description: string): readonly unknown[] {
	if (!isArrayOfUnknownValues(value)) {
		throw new TypeError(`${description} is not a JSON array`);
	}
	return value;
}

export function requireStringPropertyOfJsonObject(
	record: Readonly<Record<string, unknown>>,
	key: string,
	description: string,
): string {
	const value = record[key];
	if (typeof value !== 'string') {
		throw new TypeError(`${description}: ${key} is not a string`);
	}
	return value;
}

export function requireJsonValue(value: unknown, description: string): JsonValue {
	if (value === null || typeof value === 'boolean' || typeof value === 'string') {
		return value;
	}
	if (typeof value === 'number') {
		return value;
	}
	if (isArrayOfUnknownValues(value)) {
		return value.map((item, index) => requireJsonValue(item, `${description}[${index}]`));
	}
	if (isJsonObjectRecord(value)) {
		const converted: Record<string, JsonValue> = {};
		for (const [key, item] of Object.entries(value)) {
			converted[key] = requireJsonValue(item, `${description}.${key}`);
		}
		return converted;
	}
	throw new TypeError(`${description} is not a JSON value`);
}

export function comparePythonStringsByCodePoint(left: string, right: string): number {
	const leftCodePoints = Array.from(left, (character) => character.codePointAt(0) ?? 0);
	const rightCodePoints = Array.from(right, (character) => character.codePointAt(0) ?? 0);
	const sharedLength = Math.min(leftCodePoints.length, rightCodePoints.length);
	for (let index = 0; index < sharedLength; index += 1) {
		const difference = (leftCodePoints[index] ?? 0) - (rightCodePoints[index] ?? 0);
		if (difference !== 0) {
			return difference;
		}
	}
	return leftCodePoints.length - rightCodePoints.length;
}

/**
 * Layouts of Python's `json.dumps`: `indent=2` separates items with `,` and
 * keys with `: `; no indent separates with `, ` and `: `; `compact` matches
 * `separators=(',', ':')`.
 */
export type PythonJsonDumpsLayout =
	| { readonly kind: 'indented'; readonly indentation: number; readonly sortKeys: boolean }
	| { readonly kind: 'single-line-with-spaces'; readonly sortKeys: boolean }
	| { readonly kind: 'compact'; readonly sortKeys: boolean };

const shortEscapesOfPythonJsonEncoder: ReadonlyMap<string, string> = new Map([
	['\\', '\\\\'],
	['"', '\\"'],
	['\b', '\\b'],
	['\f', '\\f'],
	['\n', '\\n'],
	['\r', '\\r'],
	['\t', '\\t'],
]);

function encodeStringLikePythonJsonWithEnsureAscii(text: string): string {
	let encoded = '"';
	for (let index = 0; index < text.length; index += 1) {
		const character = text.charAt(index);
		const codeUnit = text.charCodeAt(index);
		const shortEscape = shortEscapesOfPythonJsonEncoder.get(character);
		if (shortEscape !== undefined) {
			encoded += shortEscape;
		} else if (codeUnit >= 0x20 && codeUnit <= 0x7e) {
			encoded += character;
		} else {
			encoded += `\\u${codeUnit.toString(16).padStart(4, '0')}`;
		}
	}
	return `${encoded}"`;
}

export function serializeJsonWithPythonJsonDumpsLayout(
	value: JsonValue,
	layout: PythonJsonDumpsLayout,
): string {
	const itemSeparator = layout.kind === 'single-line-with-spaces' ? ', ' : ',';
	const keySeparator = layout.kind === 'compact' ? ':' : ': ';
	const serialize = (item: JsonValue, depth: number): string => {
		if (item === null) {
			return 'null';
		}
		if (typeof item === 'boolean') {
			return item ? 'true' : 'false';
		}
		if (typeof item === 'number') {
			if (!Number.isSafeInteger(item)) {
				throw new TypeError(`Only integers serialize like Python's json module: ${item}`);
			}
			return String(item);
		}
		if (typeof item === 'string') {
			return encodeStringLikePythonJsonWithEnsureAscii(item);
		}
		const opening = isReadonlyJsonArray(item) ? '[' : '{';
		const closing = isReadonlyJsonArray(item) ? ']' : '}';
		const parts = isReadonlyJsonArray(item)
			? item.map((element) => serialize(element, depth + 1))
			: orderedObjectEntries(item, layout.sortKeys).map(
				([key, element]) =>
					`${encodeStringLikePythonJsonWithEnsureAscii(key)}${keySeparator}${serialize(element, depth + 1)}`,
			);
		if (parts.length === 0) {
			return `${opening}${closing}`;
		}
		if (layout.kind !== 'indented') {
			return `${opening}${parts.join(itemSeparator)}${closing}`;
		}
		const innerIndentation = `\n${' '.repeat(layout.indentation * (depth + 1))}`;
		const outerIndentation = `\n${' '.repeat(layout.indentation * depth)}`;
		return `${opening}${innerIndentation}${
			parts.join(`${itemSeparator}${innerIndentation}`)
		}${outerIndentation}${closing}`;
	};
	return serialize(value, 0);
}

function isReadonlyJsonArray(value: JsonValue): value is readonly JsonValue[] {
	return Array.isArray(value);
}

function orderedObjectEntries(
	record: { readonly [key: string]: JsonValue },
	sortKeys: boolean,
): (readonly [string, JsonValue])[] {
	const entries = Object.entries(record);
	return sortKeys ? entries.sort(([left], [right]) => comparePythonStringsByCodePoint(left, right)) : entries;
}

export function requireJsonObjectValue(value: JsonValue, description: string): JsonObject {
	if (value === null || typeof value !== 'object' || isReadonlyJsonArray(value)) {
		throw new TypeError(`${description} is not a JSON object`);
	}
	return value;
}
