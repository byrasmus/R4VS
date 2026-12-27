import type {Result} from './workbench';

export const protocolVersion = 2;

type DebugScope = {
  frame: number;
  /** The file and lines each frame has reached, or null where R knows of none. */
  frames: {name: string; path: string | null; line: number | null; end: number | null}[];
  /** The code of the selected frame as R read it, to tell whether the editor still shows it. */
  here: {start: number; text: string} | null;
  objects: {name: string; kind: string; sample: string | null}[];
};

/** A message or a warning in the output: start, end in UTF-16 units and 1 for a warning. */
export type Mark = [start: number, end: number, warning: number];
export type Reply = {
  v: number;
  id: number;
  session: string;
  origin?: 'user' | 'agent';
  // interrupt is empty when R can be interrupted, otherwise the reason it cannot.
  ready?: {
    pid: number;
    version: string;
    embedded?: boolean;
    interrupt?: string;
    wd?: string;
    home?: string;
    searchPath?: string[];
  };
  readCapacity?: number;
  rejected?: string;
  // Refused only because R was busy.
  busy?: true;
  continuation?: boolean;
  cancelled?: boolean;
  running?: true;
  accepted?: true;
  // The request an interrupt was sent to.
  interrupting?: number;
  owner?: number;
  prompt?: number;
  kind?: 'input' | 'code' | 'debug';
  segment?: string;
  marks?: Mark[];
  scope?: DebugScope;
  question?: string;
  hostCall?: number;
  payload?: {method: string; args?: Record<string, unknown>};
  turn?: boolean;
  output: string;
  tableText?: string;
  imageBytes?: number;
  // The PNG that Rust wrote after the reply line.
  image?: Uint8Array;
  result: Result;
};

class TableFrame {
  private decoder = new TextDecoder('utf-8', {fatal: true, ignoreBOM: true});
  private buffer?: Buffer;
  private used = 0;
  private bytes = 0;
  private last = 0;
  private text = '';

  readonly header: string;

  constructor(header: string) {
    this.header = header;
  }

  append(part: Buffer, final: boolean) {
    // Check braces on the wire to avoid flattening the decoded string.
    if (part.length) {
      if (!this.bytes && part[0] !== 0x7b) throw new Error('Invalid full table frame.');
      this.last = part[part.length - 1]!;
    }
    this.bytes += part.length;
    if (!part.length && !final) return;
    if (final && !this.buffer) {
      this.text = this.decoder.decode(part);
      return;
    }
    // Decoding each pipe chunk grew the V8 heap on repeated full reads.
    // Reuse one 1 MiB conversion buffer while keeping the total unbounded.
    const buffer = (this.buffer ??= Buffer.allocUnsafe(1024 * 1024));
    while (part.length) {
      const copied = part.copy(buffer, this.used);
      this.used += copied;
      part = part.subarray(copied);
      if (this.used === buffer.length) {
        this.text += this.decoder.decode(buffer, {stream: true});
        this.used = 0;
      }
    }
    if (final) this.text += this.decoder.decode(buffer.subarray(0, this.used));
  }

  complete(expected: unknown) {
    if (this.last !== 0x7d || this.bytes !== expected) throw new Error('Invalid full table frame.');
    return this.text;
  }
}

// Split the runtime's stdout into replies. A line that announces imageBytes is
// followed by exactly that many PNG bytes, which may contain any byte value.
// An unfinished frame at end of stream is never emitted.
export async function* readReplies(input: AsyncIterable<Buffer>): AsyncGenerator<Reply> {
  let chunks: Buffer[] = [];
  let size = 0;
  let waiting: Reply | undefined;
  let table: TableFrame | undefined;
  const take = () => {
    const whole = chunks.length === 1 ? chunks[0]! : Buffer.concat(chunks, size);
    chunks = [];
    size = 0;
    return whole;
  };
  for await (let data of input) {
    while (data.length) {
      if (waiting) {
        const part = data.subarray(0, waiting.imageBytes! - size);
        chunks.push(part);
        size += part.length;
        data = data.subarray(part.length);
        if (size < waiting.imageBytes!) break;
        const reply = waiting;
        waiting = undefined;
        const png = take();
        // VS Code sends only a plain Uint8Array to a webview as bytes. A Buffer would arrive as JSON.
        reply.image = new Uint8Array(png.buffer, png.byteOffset, png.length);
        yield reply;
        continue;
      }
      const end = data.indexOf(10);
      let part = end < 0 ? data : data.subarray(0, end);
      if (!table) {
        const separator = part.indexOf(0x1e);
        const header = separator < 0 ? part : part.subarray(0, separator);
        chunks.push(header);
        size += header.length;
        if (separator >= 0) {
          table = new TableFrame(take().toString('utf8'));
          part = part.subarray(separator + 1);
        }
      }
      table?.append(part, end >= 0);
      if (end < 0) break;
      const reply = parseReply(table?.header ?? take().toString('utf8'), table);
      table = undefined;
      data = data.subarray(end + 1);
      if (reply.imageBytes === undefined) yield reply;
      else waiting = reply;
    }
  }
}

/** R was busy. The same request can succeed later. */
export class BusyError extends Error {}

// Only Rust parses the complete table. Verify the promised UTF-8 bytes before
// exposing any of it.
export function parseReply(header: string, table?: TableFrame): Reply {
  const reply = JSON.parse(header);
  if (reply.v !== protocolVersion || typeof reply.session !== 'string' || !/^[0-9a-f]{32}$/.test(reply.session))
    throw new Error('Invalid runtime protocol or session.');
  if ('tableText' in reply) throw new Error('Unexpected table text.');
  const kinds = [
    'ready',
    'rejected',
    'continuation',
    'cancelled',
    'turn',
    'result',
    'running',
    'prompt',
    'hostCall',
    'accepted',
    'interrupting'
  ];
  const token = (value: number) => Number.isInteger(value) && value > 0 && value <= 0xffffffff;
  if (
    kinds.filter(key => key in reply).length !== 1 ||
    ('running' in reply && reply.running !== true) ||
    ('accepted' in reply && reply.accepted !== true) ||
    ('interrupting' in reply && !token(reply.interrupting)) ||
    ('hostCall' in reply
      ? !token(reply.hostCall) || !reply.payload || typeof reply.payload.method !== 'string'
      : 'payload' in reply) ||
    (reply.running || 'prompt' in reply ? !token(reply.owner) : 'owner' in reply) ||
    ('prompt' in reply
      ? !token(reply.prompt) || !['code', 'input', 'debug'].includes(reply.kind) || typeof reply.question !== 'string'
      : 'kind' in reply || 'question' in reply) ||
    (reply.kind === 'debug' ? typeof reply.segment !== 'string' : 'segment' in reply) ||
    ('continuation' in reply && typeof reply.continuation !== 'boolean') ||
    ('cancelled' in reply && reply.cancelled !== true) ||
    ('turn' in reply && reply.turn !== true) ||
    ('busy' in reply && (reply.busy !== true || !('rejected' in reply))) ||
    ('rejected' in reply && (typeof reply.rejected !== 'string' || !reply.rejected))
  )
    throw new Error('Invalid R reply.');
  if (
    'marks' in reply &&
    (!Array.isArray(reply.marks) ||
      !reply.marks.every(
        (mark: unknown) =>
          Array.isArray(mark) && mark.length === 3 && mark.every(value => Number.isSafeInteger(value) && value >= 0)
      ))
  )
    throw new Error('Invalid output marks.');
  if ('scope' in reply) {
    const scope: DebugScope = reply.scope;
    if (
      reply.kind !== 'debug' ||
      !token(scope?.frame) ||
      !Array.isArray(scope.frames) ||
      scope.frame > scope.frames.length ||
      !Array.isArray(scope.objects) ||
      !scope.frames.every(
        f =>
          typeof f?.name === 'string' &&
          (f.path === null || typeof f.path === 'string') &&
          (f.line === null ? f.end === null : token(f.line) && token(f.end!) && f.end! >= f.line) &&
          Object.keys(f).length === 4
      ) ||
      (scope.here !== null && (!token(scope.here?.start) || typeof scope.here.text !== 'string')) ||
      !scope.objects.every(
        o =>
          typeof o?.name === 'string' &&
          typeof o.kind === 'string' &&
          (o.sample === null || typeof o.sample === 'string') &&
          Object.keys(o).length === 3
      )
    )
      throw new Error('Invalid debugger scope.');
  }
  if ('result' in reply) {
    const result = reply.result;
    if (
      !Number.isSafeInteger(result?.count) ||
      result.count < 0 ||
      (result.cpuMs !== undefined && (!Number.isSafeInteger(result.cpuMs) || result.cpuMs < 0)) ||
      (result.error !== null && typeof result.error !== 'string') ||
      typeof reply.output !== 'string' ||
      !['user', 'agent'].includes(reply.origin)
    )
      throw new Error('Invalid R snapshot.');
  }
  if (reply.ready !== undefined) {
    if (
      typeof reply.ready?.version !== 'string' ||
      !Number.isSafeInteger(reply.ready.pid) ||
      reply.ready.pid < 1 ||
      (reply.ready.embedded !== undefined && typeof reply.ready.embedded !== 'boolean') ||
      !Number.isSafeInteger(reply.readCapacity) ||
      reply.readCapacity < 1
    )
      throw new Error('Invalid R session startup.');
  } else if (!Number.isSafeInteger(reply.id) || reply.id < 1) {
    throw new Error('Invalid R request identifier.');
  }
  if (table || 'tableBytes' in reply) {
    if (!table || reply.result?.error !== null || reply.result.table !== undefined)
      throw new Error('Invalid full table frame.');
    reply.tableText = table.complete(reply.tableBytes);
  }
  if ('imageBytes' in reply) {
    const render = reply.result?.render;
    if (
      !Number.isSafeInteger(reply.imageBytes) ||
      reply.imageBytes < 1 ||
      reply.result.error !== null ||
      !Number.isSafeInteger(render?.width) ||
      !Number.isSafeInteger(render?.height)
    )
      throw new Error('Invalid image frame.');
  } else if (reply.result?.render !== undefined) throw new Error('Missing image frame.');
  return reply;
}
