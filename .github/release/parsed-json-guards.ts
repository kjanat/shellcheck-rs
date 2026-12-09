export function parseJsonText(text: string): unknown {
	const parsed: unknown = JSON.parse(text);
	return parsed;
}

export function isJsonObject(value: unknown): value is Readonly<Record<string, unknown>> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function isJsonArray(value: unknown): value is readonly unknown[] {
	return Array.isArray(value);
}

export function requireJsonObject(value: unknown, description: string): Readonly<Record<string, unknown>> {
	if (!isJsonObject(value)) {
		throw new TypeError(`${description} is not a JSON object`);
	}
	return value;
}

export function requireJsonArray(value: unknown, description: string): readonly unknown[] {
	if (!isJsonArray(value)) {
		throw new TypeError(`${description} is not a JSON array`);
	}
	return value;
}

export function requireStringField(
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
