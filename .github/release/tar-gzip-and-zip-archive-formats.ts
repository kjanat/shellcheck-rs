import { readFileSync } from 'node:fs';
import path from 'node:path';
import { crc32, deflateRawSync, gunzipSync, inflateRawSync } from 'node:zlib';

const tarBlockSizeInBytes = 512;
const tarRecordSizeInBytes = 20 * tarBlockSizeInBytes;
const posixUstarMagicAndVersion = Buffer.from('ustar\u000000', 'latin1');

export type TarEntryToWrite =
	| {
		readonly kind: 'regular-file';
		readonly memberPath: string;
		readonly contents: Uint8Array;
		readonly permissionMode: number;
		readonly modificationTimeInSeconds: number;
	}
	| { readonly kind: 'hard-link'; readonly memberPath: string; readonly linkTarget: string }
	| { readonly kind: 'directory'; readonly memberPath: string };

export type ArchiveMember =
	| {
		readonly kind: 'regular-file';
		readonly name: string;
		readonly contents: Buffer;
		readonly permissionMode: number;
	}
	| { readonly kind: 'directory'; readonly name: string }
	| { readonly kind: 'hard-link'; readonly name: string; readonly linkTarget: string }
	| { readonly kind: 'symbolic-link'; readonly name: string; readonly linkTarget: string }
	| { readonly kind: 'other'; readonly name: string; readonly typeFlag: string };

function encodeTarStringField(value: string, fieldLength: number): Buffer {
	const field = Buffer.alloc(fieldLength);
	Buffer.from(value, 'utf8').copy(field, 0, 0, fieldLength);
	return field;
}

function encodeTarOctalNumberField(value: number, fieldLength: number): Buffer {
	return Buffer.from(`${value.toString(8).padStart(fieldLength - 1, '0')}\u0000`, 'latin1');
}

/** Mirrors `tarfile.TarInfo._create_header` in Python's USTAR layout. */
function createTarHeaderBlock(fields: {
	readonly name: string;
	readonly permissionMode: number;
	readonly sizeInBytes: number;
	readonly modificationTimeInSeconds: number;
	readonly typeFlag: string;
	readonly linkName: string;
}): Buffer {
	const header = Buffer.concat([
		encodeTarStringField(fields.name, 100),
		encodeTarOctalNumberField(fields.permissionMode & 0o7777, 8),
		encodeTarOctalNumberField(0, 8),
		encodeTarOctalNumberField(0, 8),
		encodeTarOctalNumberField(fields.sizeInBytes, 12),
		encodeTarOctalNumberField(fields.modificationTimeInSeconds, 12),
		Buffer.from('        ', 'latin1'),
		Buffer.from(fields.typeFlag, 'latin1'),
		encodeTarStringField(fields.linkName, 100),
		posixUstarMagicAndVersion,
		encodeTarStringField('', 32),
		encodeTarStringField('', 32),
		encodeTarStringField('', 8),
		encodeTarStringField('', 8),
		encodeTarStringField('', 155),
	]);
	const block = Buffer.alloc(tarBlockSizeInBytes);
	header.copy(block);
	let checksum = 0;
	for (const byte of block) {
		checksum += byte;
	}
	Buffer.from(`${checksum.toString(8).padStart(6, '0')}\u0000`, 'latin1').copy(block, 148);
	return block;
}

function padToTarBlockBoundary(contents: Uint8Array): Buffer {
	const remainder = contents.length % tarBlockSizeInBytes;
	const padding = remainder === 0 ? 0 : tarBlockSizeInBytes - remainder;
	return Buffer.concat([contents, Buffer.alloc(padding)]);
}

/** Python's `_create_pax_generic_header` record: its length prefix counts itself. */
function encodePaxExtendedHeaderRecord(keyword: string, value: string): Buffer {
	const recordWithoutLength = Buffer.byteLength(keyword) + Buffer.byteLength(value) + 3;
	let length = 0;
	let previousLength = 0;
	for (;;) {
		length = recordWithoutLength + String(previousLength).length;
		if (length === previousLength) {
			break;
		}
		previousLength = length;
	}
	return Buffer.from(`${length} ${keyword}=${value}\n`, 'utf8');
}

function createPaxExtendedHeaderBlocksWhenFieldsOverflow(
	memberPath: string,
	linkTarget: string,
): Buffer {
	const records: Buffer[] = [];
	const nonAscii = /[^\u0000-\u007f]/u;
	if (nonAscii.test(memberPath) || memberPath.length > 100) {
		records.push(encodePaxExtendedHeaderRecord('path', memberPath));
	}
	if (nonAscii.test(linkTarget) || linkTarget.length > 100) {
		records.push(encodePaxExtendedHeaderRecord('linkpath', linkTarget));
	}
	if (records.length === 0) {
		return Buffer.alloc(0);
	}
	const payload = Buffer.concat(records);
	return Buffer.concat([
		createTarHeaderBlock({
			name: '././@PaxHeader',
			permissionMode: 0,
			sizeInBytes: payload.length,
			modificationTimeInSeconds: 0,
			typeFlag: 'x',
			linkName: '',
		}),
		padToTarBlockBoundary(payload),
	]);
}

/**
 * The bytes Python's `tarfile` writes in its default PAX format for these
 * entries: zero uid and gid, empty user and group names, two zero end
 * blocks, padded to a 10240-byte record.
 */
export function createTarArchiveBytesLikePythonTarfile(entries: readonly TarEntryToWrite[]): Buffer {
	const blocks: Buffer[] = [];
	for (const entry of entries) {
		const linkTarget = entry.kind === 'hard-link' ? entry.linkTarget : '';
		blocks.push(createPaxExtendedHeaderBlocksWhenFieldsOverflow(entry.memberPath, linkTarget));
		switch (entry.kind) {
			case 'regular-file':
				blocks.push(
					createTarHeaderBlock({
						name: entry.memberPath,
						permissionMode: entry.permissionMode,
						sizeInBytes: entry.contents.length,
						modificationTimeInSeconds: entry.modificationTimeInSeconds,
						typeFlag: '0',
						linkName: '',
					}),
					padToTarBlockBoundary(entry.contents),
				);
				break;
			case 'hard-link':
				blocks.push(
					createTarHeaderBlock({
						name: entry.memberPath,
						permissionMode: 0o644,
						sizeInBytes: 0,
						modificationTimeInSeconds: 0,
						typeFlag: '1',
						linkName: entry.linkTarget,
					}),
				);
				break;
			case 'directory':
				blocks.push(
					createTarHeaderBlock({
						name: entry.memberPath,
						permissionMode: 0o644,
						sizeInBytes: 0,
						modificationTimeInSeconds: 0,
						typeFlag: '5',
						linkName: '',
					}),
				);
				break;
		}
	}
	blocks.push(Buffer.alloc(2 * tarBlockSizeInBytes));
	const archive = Buffer.concat(blocks);
	const remainder = archive.length % tarRecordSizeInBytes;
	return remainder === 0
		? archive
		: Buffer.concat([archive, Buffer.alloc(tarRecordSizeInBytes - remainder)]);
}

/**
 * The gzip member Python's `gzip.GzipFile(filename="", mtime=...)` writes at
 * its default level 6 since Python 3.14: no file name, extra flags 0,
 * operating system 255.
 */
export function compressWithGzipHeaderLikePythonGzipFile(
	data: Uint8Array,
	modificationTimeInSeconds: number,
): Buffer {
	const header = Buffer.alloc(10);
	header.writeUInt8(0x1f, 0);
	header.writeUInt8(0x8b, 1);
	header.writeUInt8(8, 2);
	header.writeUInt8(0, 3);
	header.writeUInt32LE(modificationTimeInSeconds >>> 0, 4);
	header.writeUInt8(0, 8);
	header.writeUInt8(255, 9);
	const trailer = Buffer.alloc(8);
	trailer.writeUInt32LE(crc32(data), 0);
	trailer.writeUInt32LE(data.length >>> 0, 4);
	return Buffer.concat([header, deflateRawSync(data, { level: 6, memLevel: 8 }), trailer]);
}

export interface ZipEntryToWrite {
	readonly memberPath: string;
	readonly contents: Uint8Array;
	readonly unixPermissionAndTypeBits: number;
}

/**
 * The bytes Python's `zipfile.ZipFile.writestr` writes for deflated entries
 * dated 1980-01-01 00:00:00, created on Unix, without extra fields.
 */
export function createZipArchiveBytesLikePythonZipfile(entries: readonly ZipEntryToWrite[]): Buffer {
	const dosTime = 0;
	const dosDate = (0 << 9) | (1 << 5) | 1;
	const localSections: Buffer[] = [];
	const centralDirectoryRecords: Buffer[] = [];
	let offset = 0;
	for (const entry of entries) {
		const name = Buffer.from(entry.memberPath, 'utf8');
		const generalPurposeFlags = /[^\u0000-\u007f]/u.test(entry.memberPath) ? 0x800 : 0;
		const compressed = deflateRawSync(entry.contents, { level: 6 });
		const checksum = crc32(entry.contents);
		const localHeader = Buffer.alloc(30);
		localHeader.writeUInt32LE(0x04034b50, 0);
		localHeader.writeUInt16LE(20, 4);
		localHeader.writeUInt16LE(generalPurposeFlags, 6);
		localHeader.writeUInt16LE(8, 8);
		localHeader.writeUInt16LE(dosTime, 10);
		localHeader.writeUInt16LE(dosDate, 12);
		localHeader.writeUInt32LE(checksum, 14);
		localHeader.writeUInt32LE(compressed.length, 18);
		localHeader.writeUInt32LE(entry.contents.length, 22);
		localHeader.writeUInt16LE(name.length, 26);
		localHeader.writeUInt16LE(0, 28);
		const centralRecord = Buffer.alloc(46);
		centralRecord.writeUInt32LE(0x02014b50, 0);
		centralRecord.writeUInt8(20, 4);
		centralRecord.writeUInt8(3, 5);
		centralRecord.writeUInt8(20, 6);
		centralRecord.writeUInt8(0, 7);
		centralRecord.writeUInt16LE(generalPurposeFlags, 8);
		centralRecord.writeUInt16LE(8, 10);
		centralRecord.writeUInt16LE(dosTime, 12);
		centralRecord.writeUInt16LE(dosDate, 14);
		centralRecord.writeUInt32LE(checksum, 16);
		centralRecord.writeUInt32LE(compressed.length, 20);
		centralRecord.writeUInt32LE(entry.contents.length, 24);
		centralRecord.writeUInt16LE(name.length, 28);
		centralRecord.writeUInt16LE(0, 30);
		centralRecord.writeUInt16LE(0, 32);
		centralRecord.writeUInt16LE(0, 34);
		centralRecord.writeUInt16LE(0, 36);
		centralRecord.writeUInt32LE(entry.unixPermissionAndTypeBits * 0x10000, 38);
		centralRecord.writeUInt32LE(offset, 42);
		localSections.push(localHeader, name, compressed);
		centralDirectoryRecords.push(centralRecord, name);
		offset += localHeader.length + name.length + compressed.length;
	}
	const centralDirectory = Buffer.concat(centralDirectoryRecords);
	const endOfCentralDirectory = Buffer.alloc(22);
	endOfCentralDirectory.writeUInt32LE(0x06054b50, 0);
	endOfCentralDirectory.writeUInt16LE(0, 4);
	endOfCentralDirectory.writeUInt16LE(0, 6);
	endOfCentralDirectory.writeUInt16LE(entries.length, 8);
	endOfCentralDirectory.writeUInt16LE(entries.length, 10);
	endOfCentralDirectory.writeUInt32LE(centralDirectory.length, 12);
	endOfCentralDirectory.writeUInt32LE(offset, 16);
	endOfCentralDirectory.writeUInt16LE(0, 20);
	return Buffer.concat([...localSections, centralDirectory, endOfCentralDirectory]);
}

function decodeNullTerminatedTarField(field: Buffer): string {
	const end = field.indexOf(0);
	return field.subarray(0, end === -1 ? field.length : end).toString('utf8');
}

function decodeTarNumberField(field: Buffer): number {
	const firstByte = field[0];
	if (firstByte === 0o200 || firstByte === 0o377) {
		let value = 0;
		for (let index = 1; index < field.length; index += 1) {
			value = value * 256 + (field[index] ?? 0);
		}
		return firstByte === 0o377 ? value - 256 ** (field.length - 1) : value;
	}
	const text = decodeNullTerminatedTarField(field).trim();
	if (text === '') {
		return 0;
	}
	if (!/^[0-7]+$/u.test(text)) {
		throw new Error('invalid header');
	}
	return Number.parseInt(text, 8);
}

function tarHeaderChecksumMatches(block: Buffer): boolean {
	const recorded = decodeTarNumberField(block.subarray(148, 156));
	let unsignedSum = 256;
	let signedSum = 256;
	for (let index = 0; index < tarBlockSizeInBytes; index += 1) {
		if (index >= 148 && index < 156) {
			continue;
		}
		const byte = block[index] ?? 0;
		unsignedSum += byte;
		signedSum += byte > 127 ? byte - 256 : byte;
	}
	return recorded === unsignedSum || recorded === signedSum;
}

function parsePaxExtendedHeaderRecords(payload: Buffer): Map<string, string> {
	const records = new Map<string, string>();
	let position = 0;
	while (position < payload.length && payload[position] !== 0) {
		const space = payload.indexOf(0x20, position);
		if (space === -1) {
			throw new Error('invalid header');
		}
		const length = Number.parseInt(payload.subarray(position, space).toString('latin1'), 10);
		if (!Number.isSafeInteger(length) || length <= 0) {
			throw new Error('invalid header');
		}
		const record = payload.subarray(space + 1, position + length - 1).toString('utf8');
		const equals = record.indexOf('=');
		if (equals === -1) {
			throw new Error('invalid header');
		}
		records.set(record.slice(0, equals), record.slice(equals + 1));
		position += length;
	}
	return records;
}

const regularTarTypeFlags = new Set(['0', '\u0000', '7']);
const supportedTarTypeFlags = new Set(['0', '\u0000', '1', '2', '5', '6', '7', '3', '4', 'L', 'K', 'S']);

function decompressTarArchiveWhenGzipped(bytes: Buffer): Buffer {
	if (bytes[0] === 0x1f && bytes[1] === 0x8b) {
		return gunzipSync(bytes);
	}
	return bytes;
}

/** Reads members the way Python's `tarfile` lists them, in archive order. */
export function readTarArchiveMembers(archiveBytes: Buffer): ArchiveMember[] {
	const archive = decompressTarArchiveWhenGzipped(archiveBytes);
	const members: ArchiveMember[] = [];
	const globalPaxRecords = new Map<string, string>();
	let pendingPaxRecords = new Map<string, string>();
	let pendingLongName: string | undefined;
	let pendingLongLinkName: string | undefined;
	let offset = 0;
	while (offset + tarBlockSizeInBytes <= archive.length) {
		const block = archive.subarray(offset, offset + tarBlockSizeInBytes);
		if (block.every((byte) => byte === 0)) {
			break;
		}
		if (!tarHeaderChecksumMatches(block)) {
			throw new Error('bad checksum');
		}
		let typeFlag = block.subarray(156, 157).toString('latin1');
		let name = decodeNullTerminatedTarField(block.subarray(0, 100));
		let linkName = decodeNullTerminatedTarField(block.subarray(157, 257));
		const prefix = decodeNullTerminatedTarField(block.subarray(345, 500));
		const permissionMode = decodeTarNumberField(block.subarray(100, 108));
		let size = decodeTarNumberField(block.subarray(124, 136));
		offset += tarBlockSizeInBytes;
		const dataLength = Math.ceil(size / tarBlockSizeInBytes) * tarBlockSizeInBytes;
		if (typeFlag === 'x' || typeFlag === 'g') {
			const records = parsePaxExtendedHeaderRecords(archive.subarray(offset, offset + size));
			offset += dataLength;
			if (typeFlag === 'g') {
				for (const [keyword, value] of records) {
					globalPaxRecords.set(keyword, value);
				}
			} else {
				pendingPaxRecords = records;
			}
			continue;
		}
		if (typeFlag === 'L' || typeFlag === 'K') {
			const longValue = decodeNullTerminatedTarField(archive.subarray(offset, offset + size));
			offset += dataLength;
			if (typeFlag === 'L') {
				pendingLongName = longValue;
			} else {
				pendingLongLinkName = longValue;
			}
			continue;
		}
		if (typeFlag === '\u0000' && name.endsWith('/')) {
			typeFlag = '5';
		}
		if (typeFlag === '5') {
			name = name.replace(/\/+$/u, '');
		}
		if (prefix !== '' && typeFlag !== 'S') {
			name = `${prefix}/${name}`;
		}
		if (pendingLongName !== undefined) {
			name = pendingLongName;
		}
		if (pendingLongLinkName !== undefined) {
			linkName = pendingLongLinkName;
		}
		const paxRecords = new Map([...globalPaxRecords, ...pendingPaxRecords]);
		const paxPath = paxRecords.get('path');
		if (paxPath !== undefined) {
			name = paxPath;
		}
		const paxLinkPath = paxRecords.get('linkpath');
		if (paxLinkPath !== undefined) {
			linkName = paxLinkPath;
		}
		const paxSize = paxRecords.get('size');
		if (paxSize !== undefined) {
			size = Number.parseInt(paxSize, 10);
		}
		if (typeFlag === '5') {
			name = name.replace(/\/+$/u, '');
		}
		pendingPaxRecords = new Map();
		pendingLongName = undefined;
		pendingLongLinkName = undefined;
		const hasData = regularTarTypeFlags.has(typeFlag) || typeFlag === 'S'
			|| !supportedTarTypeFlags.has(typeFlag);
		if (hasData) {
			const contents = Buffer.from(archive.subarray(offset, offset + size));
			if (contents.length !== size) {
				throw new Error('unexpected end of data');
			}
			offset += Math.ceil(size / tarBlockSizeInBytes) * tarBlockSizeInBytes;
			if (regularTarTypeFlags.has(typeFlag)) {
				members.push({ kind: 'regular-file', name, contents, permissionMode });
				continue;
			}
		}
		if (typeFlag === '5') {
			members.push({ kind: 'directory', name });
		} else if (typeFlag === '1') {
			members.push({ kind: 'hard-link', name, linkTarget: linkName });
		} else if (typeFlag === '2') {
			members.push({ kind: 'symbolic-link', name, linkTarget: linkName });
		} else {
			members.push({ kind: 'other', name, typeFlag });
		}
	}
	return members;
}

/**
 * Python's `TarFile.extractfile(name).read()`: the last member of that name,
 * following hard and symbolic links to an earlier regular file.
 */
export function readRegularFileMemberOfTarArchive(
	members: readonly ArchiveMember[],
	memberName: string,
): Buffer {
	const findLastMemberBefore = (name: string, limit: number): number => {
		for (let index = limit - 1; index >= 0; index -= 1) {
			if (members[index]?.name === name) {
				return index;
			}
		}
		return -1;
	};
	let index = findLastMemberBefore(memberName, members.length);
	if (index === -1) {
		throw new Error(`filename '${memberName}' not found`);
	}
	for (;;) {
		const member = members[index];
		if (member === undefined) {
			throw new Error(`filename '${memberName}' not found`);
		}
		if (member.kind === 'regular-file') {
			return member.contents;
		}
		if (member.kind === 'hard-link' || member.kind === 'symbolic-link') {
			const target = member.kind === 'hard-link'
				? member.linkTarget
				: path.posix.normalize(
					[path.posix.dirname(member.name), member.linkTarget].filter((part) => part !== '').join('/'),
				);
			const targetIndex = findLastMemberBefore(target, index);
			if (targetIndex === -1) {
				throw new Error(`linkname '${target}' not found`);
			}
			index = targetIndex;
			continue;
		}
		throw new Error(`${memberName} is not a regular file`);
	}
}

export interface ZipCentralDirectoryMember {
	readonly name: string;
	readonly contents: Buffer;
	readonly externalAttributes: number;
}

/** Reads every entry of a zip archive in central directory order. */
export function readZipArchiveMembers(archive: Buffer): ZipCentralDirectoryMember[] {
	const searchStart = Math.max(0, archive.length - (22 + 0xffff));
	let endRecordOffset = -1;
	for (let candidate = archive.length - 22; candidate >= searchStart; candidate -= 1) {
		if (archive.readUInt32LE(candidate) === 0x06054b50) {
			endRecordOffset = candidate;
			break;
		}
	}
	if (endRecordOffset === -1) {
		throw new Error('File is not a zip file');
	}
	if (endRecordOffset >= 20 && archive.readUInt32LE(endRecordOffset - 20) === 0x07064b50) {
		throw new Error('ZIP64 archives are not supported');
	}
	const entryCount = archive.readUInt16LE(endRecordOffset + 10);
	const centralDirectorySize = archive.readUInt32LE(endRecordOffset + 12);
	const centralDirectoryOffset = archive.readUInt32LE(endRecordOffset + 16);
	const prependedBytes = endRecordOffset - centralDirectorySize - centralDirectoryOffset;
	if (prependedBytes < 0) {
		throw new Error('Bad offset for central directory');
	}
	const members: ZipCentralDirectoryMember[] = [];
	let position = centralDirectoryOffset + prependedBytes;
	for (let entry = 0; entry < entryCount; entry += 1) {
		if (archive.readUInt32LE(position) !== 0x02014b50) {
			throw new Error('Bad magic number for central directory');
		}
		const flags = archive.readUInt16LE(position + 8);
		const compressionMethod = archive.readUInt16LE(position + 10);
		const expectedChecksum = archive.readUInt32LE(position + 16);
		const compressedSize = archive.readUInt32LE(position + 20);
		const uncompressedSize = archive.readUInt32LE(position + 24);
		const nameLength = archive.readUInt16LE(position + 28);
		const extraLength = archive.readUInt16LE(position + 30);
		const commentLength = archive.readUInt16LE(position + 32);
		const externalAttributes = archive.readUInt32LE(position + 38);
		const localHeaderOffset = archive.readUInt32LE(position + 42) + prependedBytes;
		const nameBytes = archive.subarray(position + 46, position + 46 + nameLength);
		position += 46 + nameLength + extraLength + commentLength;
		if ((flags & 0x800) === 0 && nameBytes.some((byte) => byte > 0x7f)) {
			throw new Error('Zip member names must be ASCII or flagged as UTF-8');
		}
		const name = nameBytes.toString('utf8');
		if ((flags & 1) !== 0) {
			throw new Error(`File ${name} is encrypted`);
		}
		if (archive.readUInt32LE(localHeaderOffset) !== 0x04034b50) {
			throw new Error('Bad magic number for file header');
		}
		const localNameLength = archive.readUInt16LE(localHeaderOffset + 26);
		const localExtraLength = archive.readUInt16LE(localHeaderOffset + 28);
		const localName = archive.subarray(localHeaderOffset + 30, localHeaderOffset + 30 + localNameLength);
		if (!localName.equals(nameBytes)) {
			throw new Error(`File name in directory '${name}' and header '${localName.toString('utf8')}' differ.`);
		}
		const dataStart = localHeaderOffset + 30 + localNameLength + localExtraLength;
		const compressed = archive.subarray(dataStart, dataStart + compressedSize);
		let contents: Buffer;
		if (compressionMethod === 0) {
			contents = Buffer.from(compressed);
		} else if (compressionMethod === 8) {
			contents = inflateRawSync(compressed);
		} else {
			throw new Error(`compression type ${compressionMethod} is not supported`);
		}
		if (contents.length !== uncompressedSize || crc32(contents) !== expectedChecksum) {
			throw new Error(`Bad CRC-32 for file '${name}'`);
		}
		members.push({ name, contents, externalAttributes });
	}
	return members;
}

/** Python's `ZipFile.read(name)`: the last entry of that name. */
export function readNamedMemberOfZipArchive(
	members: readonly ZipCentralDirectoryMember[],
	memberName: string,
): Buffer {
	const member = members.findLast((candidate) => candidate.name === memberName);
	if (member === undefined) {
		throw new Error(`There is no item named '${memberName}' in the archive`);
	}
	return member.contents;
}

function archiveFileIsZip(archivePath: string): boolean {
	const extension = path.extname(archivePath);
	return extension === '.whl' || extension === '.zip';
}

/**
 * Every regular file of a release archive keyed by member path. A repeated
 * member name, even of a link or directory, rejects the archive: a later
 * entry could otherwise shadow the one that was verified.
 */
export function readUniqueRegularFileMembersOfArchive(archivePath: string): Map<string, Buffer> {
	const bytes = readFileSync(archivePath);
	const archiveName = path.basename(archivePath);
	if (archiveFileIsZip(archivePath)) {
		const entries = readZipArchiveMembers(bytes).filter((entry) => !entry.name.endsWith('/'));
		const names = entries.map((entry) => entry.name);
		if (names.length !== new Set(names).size) {
			throw new Error(`Duplicate archive member in ${archiveName}`);
		}
		return new Map(entries.map((entry) => [entry.name, entry.contents]));
	}
	const members = readTarArchiveMembers(bytes);
	const names = members.map((member) => member.name);
	if (names.length !== new Set(names).size) {
		throw new Error(`Duplicate archive member in ${archiveName}`);
	}
	const regularFiles = new Map<string, Buffer>();
	for (const member of members) {
		if (member.kind === 'regular-file') {
			regularFiles.set(member.name, member.contents);
		}
	}
	return regularFiles;
}

export function requireArchiveMember(members: ReadonlyMap<string, Buffer>, memberName: string): Buffer {
	const contents = members.get(memberName);
	if (contents === undefined) {
		throw new Error(`Archive member ${memberName} is missing`);
	}
	return contents;
}
