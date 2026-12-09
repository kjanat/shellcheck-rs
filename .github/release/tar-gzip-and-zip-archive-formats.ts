import { crc32, deflateRawSync, gunzipSync, inflateRawSync } from 'node:zlib';

export interface ArchiveFileToWrite {
	readonly memberPath: string;
	readonly contents: Uint8Array;
	readonly permissionMode: 0o644 | 0o755;
}

const tarBlockSizeInBytes = 512;
const tarRecordSizeInBytes = 20 * tarBlockSizeInBytes;

function tarStringField(value: string, length: number): Buffer {
	const field = Buffer.alloc(length);
	Buffer.from(value, 'utf8').copy(field, 0, 0, length);
	return field;
}

function tarOctalField(value: number, length: number): Buffer {
	return Buffer.from(`${value.toString(8).padStart(length - 1, '0')}\0`, 'latin1');
}

function padToTarBlock(data: Uint8Array): Buffer {
	const remainder = data.length % tarBlockSizeInBytes;
	return Buffer.concat([data, Buffer.alloc(remainder === 0 ? 0 : tarBlockSizeInBytes - remainder)]);
}

/**
 * The USTAR prefix and name fields of a member path: the whole path as the
 * name when it fits 100 bytes, and otherwise the longest leading directories
 * of at most 155 bytes as the prefix.
 */
function splitMemberPathIntoUstarPrefixAndName(memberPath: string): { prefix: string; name: string } {
	if (Buffer.byteLength(memberPath) <= 100) {
		return { prefix: '', name: memberPath };
	}
	for (let slash = memberPath.lastIndexOf('/'); slash > 0; slash = memberPath.lastIndexOf('/', slash - 1)) {
		const prefix = memberPath.slice(0, slash);
		const name = memberPath.slice(slash + 1);
		if (Buffer.byteLength(prefix) <= 155 && Buffer.byteLength(name) <= 100 && name !== '') {
			return { prefix, name };
		}
	}
	throw new Error(`Archive member path fits no USTAR prefix and name: ${memberPath}`);
}

/**
 * A gzipped tar archive whose bytes depend only on its arguments: USTAR
 * headers with zero owners and empty owner names, two end blocks padded to a
 * 10240-byte record, and a gzip header without a file name, extra flags 0 and
 * operating system 255 around a level 6 deflate stream.
 */
export function writeTarGzArchive(files: readonly ArchiveFileToWrite[], modificationTimeInSeconds: number): Buffer {
	const blocks: Buffer[] = [];
	for (const file of files) {
		const { prefix, name } = splitMemberPathIntoUstarPrefixAndName(file.memberPath);
		const header = Buffer.alloc(tarBlockSizeInBytes);
		tarStringField(prefix, 155).copy(header, 345);
		Buffer.concat([
			tarStringField(name, 100),
			tarOctalField(file.permissionMode, 8),
			tarOctalField(0, 8),
			tarOctalField(0, 8),
			tarOctalField(file.contents.length, 12),
			tarOctalField(modificationTimeInSeconds, 12),
			Buffer.from('        0', 'latin1'),
			Buffer.alloc(100),
			Buffer.from('ustar\u000000', 'latin1'),
		]).copy(header);
		const checksum = header.reduce((sum, byte) => sum + byte, 0);
		Buffer.from(`${checksum.toString(8).padStart(6, '0')}\0`, 'latin1').copy(header, 148);
		blocks.push(header, padToTarBlock(file.contents));
	}
	blocks.push(Buffer.alloc(2 * tarBlockSizeInBytes));
	const archive = Buffer.concat(blocks);
	const remainder = archive.length % tarRecordSizeInBytes;
	const tar = remainder === 0 ? archive : Buffer.concat([archive, Buffer.alloc(tarRecordSizeInBytes - remainder)]);
	const gzipHeader = Buffer.from([0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]);
	gzipHeader.writeUInt32LE(modificationTimeInSeconds >>> 0, 4);
	const gzipTrailer = Buffer.alloc(8);
	gzipTrailer.writeUInt32LE(crc32(tar), 0);
	gzipTrailer.writeUInt32LE(tar.length >>> 0, 4);
	return Buffer.concat([gzipHeader, deflateRawSync(tar, { level: 6 }), gzipTrailer]);
}

/**
 * A zip archive whose bytes depend only on its arguments: deflated entries
 * dated 1980-01-01, made on Unix, without extra fields.
 */
export function writeZipArchive(files: readonly ArchiveFileToWrite[]): Buffer {
	const dosDateOfFirstJanuary1980 = (1 << 5) | 1;
	const localSections: Buffer[] = [];
	const centralDirectory: Buffer[] = [];
	let offset = 0;
	for (const file of files) {
		const name = Buffer.from(file.memberPath, 'utf8');
		const flags = /[^\u0000-\u007f]/u.test(file.memberPath) ? 0x800 : 0;
		const compressed = deflateRawSync(file.contents, { level: 6 });
		const checksum = crc32(file.contents);
		const local = Buffer.alloc(30);
		local.writeUInt32LE(0x04034b50, 0);
		local.writeUInt16LE(20, 4);
		local.writeUInt16LE(flags, 6);
		local.writeUInt16LE(8, 8);
		local.writeUInt16LE(dosDateOfFirstJanuary1980, 12);
		local.writeUInt32LE(checksum, 14);
		local.writeUInt32LE(compressed.length, 18);
		local.writeUInt32LE(file.contents.length, 22);
		local.writeUInt16LE(name.length, 26);
		const central = Buffer.alloc(46);
		central.writeUInt32LE(0x02014b50, 0);
		central.writeUInt16LE((3 << 8) | 20, 4);
		central.writeUInt16LE(20, 6);
		central.writeUInt16LE(flags, 8);
		central.writeUInt16LE(8, 10);
		central.writeUInt16LE(dosDateOfFirstJanuary1980, 14);
		central.writeUInt32LE(checksum, 16);
		central.writeUInt32LE(compressed.length, 20);
		central.writeUInt32LE(file.contents.length, 24);
		central.writeUInt16LE(name.length, 28);
		central.writeUInt32LE((0o100000 | file.permissionMode) * 0x10000, 38);
		central.writeUInt32LE(offset, 42);
		localSections.push(local, name, compressed);
		centralDirectory.push(central, name);
		offset += local.length + name.length + compressed.length;
	}
	const directory = Buffer.concat(centralDirectory);
	const end = Buffer.alloc(22);
	end.writeUInt32LE(0x06054b50, 0);
	end.writeUInt16LE(files.length, 8);
	end.writeUInt16LE(files.length, 10);
	end.writeUInt32LE(directory.length, 12);
	end.writeUInt32LE(offset, 16);
	return Buffer.concat([...localSections, directory, end]);
}

function nullTerminatedField(block: Buffer, start: number, length: number): string {
	return block.toString('utf8', start, start + length).replace(/\0.*$/su, '');
}

/** Regular files of a gzipped tar archive by member path; USTAR prefixes are joined. */
export function readRegularFilesOfTarGzArchive(archive: Buffer): Map<string, Buffer> {
	const tar = gunzipSync(archive);
	const files = new Map<string, Buffer>();
	for (let offset = 0; offset + tarBlockSizeInBytes <= tar.length;) {
		const header = tar.subarray(offset, offset + tarBlockSizeInBytes);
		if (header.every((byte) => byte === 0)) {
			break;
		}
		const size = Number.parseInt(nullTerminatedField(header, 124, 12).trim() || '0', 8);
		const typeFlag = nullTerminatedField(header, 156, 1);
		const prefix = nullTerminatedField(header, 345, 155);
		const name = nullTerminatedField(header, 0, 100);
		const data = offset + tarBlockSizeInBytes;
		if (typeFlag === '0' || typeFlag === '') {
			files.set(prefix === '' ? name : `${prefix}/${name}`, tar.subarray(data, data + size));
		}
		offset = data + Math.ceil(size / tarBlockSizeInBytes) * tarBlockSizeInBytes;
	}
	return files;
}

/** Files of a zip archive by member path. */
export function readFilesOfZipArchive(archive: Buffer): Map<string, Buffer> {
	const end = archive.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]));
	if (end < 0) {
		throw new Error('Zip archive has no end of central directory record');
	}
	const files = new Map<string, Buffer>();
	let cursor = archive.readUInt32LE(end + 16);
	for (let index = 0; index < archive.readUInt16LE(end + 10); index += 1) {
		const method = archive.readUInt16LE(cursor + 10);
		const compressedSize = archive.readUInt32LE(cursor + 20);
		const nameLength = archive.readUInt16LE(cursor + 28);
		const localHeader = archive.readUInt32LE(cursor + 42);
		const name = archive.toString('utf8', cursor + 46, cursor + 46 + nameLength);
		cursor += 46 + nameLength + archive.readUInt16LE(cursor + 30) + archive.readUInt16LE(cursor + 32);
		const start = localHeader + 30 + archive.readUInt16LE(localHeader + 26) + archive.readUInt16LE(localHeader + 28);
		const raw = archive.subarray(start, start + compressedSize);
		if (method === 0) {
			files.set(name, raw);
		} else if (method === 8) {
			files.set(name, inflateRawSync(raw));
		} else {
			throw new Error(`Zip entry ${name} uses unsupported compression method ${method}`);
		}
	}
	return files;
}

/** Files of a release archive, a zip for `.zip` and `.whl` names and a gzipped tar otherwise. */
export function readFilesOfReleaseArchive(archiveName: string, archive: Buffer): Map<string, Buffer> {
	return archiveName.endsWith('.zip') || archiveName.endsWith('.whl')
		? readFilesOfZipArchive(archive)
		: readRegularFilesOfTarGzArchive(archive);
}

export function requireArchiveMember(
	files: ReadonlyMap<string, Buffer>,
	archiveName: string,
	memberPath: string,
): Buffer {
	const contents = files.get(memberPath);
	if (contents === undefined) {
		throw new Error(`${archiveName} has no ${memberPath}`);
	}
	return contents;
}
