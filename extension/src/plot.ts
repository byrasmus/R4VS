import {lstat, open, unlink} from 'node:fs/promises';
import {join} from 'node:path';

// The runtime owns the session directory. R can name only a PNG within it.
export async function takePlot(directory: string, name: string): Promise<Uint8Array> {
  if (typeof name !== 'string' || !/^plot[0-9a-f]+\.png$/i.test(name))
    throw new Error('Invalid R plot name.');
  const file = join(directory, name);
  const expected = await lstat(file);
  if (!expected.isFile() || expected.nlink !== 1) throw new Error('Invalid plot file.');
  const handle = await open(file, 'r');
  try {
    const actual = await handle.stat();
    if (actual.dev !== expected.dev || actual.ino !== expected.ino || actual.size !== expected.size)
      throw new Error('Plot changed before loading.');
    const bytes = new Uint8Array(actual.size);
    let offset = 0;
    while (offset < bytes.length) {
      const {bytesRead} = await handle.read(bytes, offset, bytes.length - offset, offset);
      if (!bytesRead) throw new Error('Incomplete plot.');
      offset += bytesRead;
    }
    const header = [137,80,78,71,13,10,26,10];
    const end = [0,0,0,0,73,69,78,68,174,66,96,130];
    if (!header.every((byte,i) => bytes[i] === byte) ||
        !end.every((byte,i) => bytes[bytes.length-end.length+i] === byte))
      throw new Error('Invalid or incomplete PNG.');
    return bytes;
  } finally {
    await handle.close();
    await unlink(file);
  }
}
