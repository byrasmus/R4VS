import type {Result} from './workbench';

export const protocolVersion = 2;

type DebugScope = {
  frame: number;
  frames: {name: string; line: number | null}[];
  objects: {name: string; kind: string; sample: string | null}[];
};

export type Reply = {
  v: number;
  id: number;
  session: string;
  origin?: 'user' | 'agent';
  // interrupt is empty when R can be interrupted, otherwise the reason it cannot.
  ready?: {pid: number; version: string; interrupt?: string; wd?: string | null; home?: string};
  readCapacity?: number;
  rejected?: string;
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
  scope?: DebugScope;
  question?: string;
  turn?: boolean;
  output: string;
  tableText?: string;
  imageBytes?: number;
  // The PNG that Rust wrote after the reply line.
  image?: Uint8Array;
  result: Result;
};

// Split the runtime's stdout into replies. A line that announces imageBytes is
// followed by exactly that many PNG bytes, which may contain any byte value.
// An unfinished frame at end of stream is never emitted.
export async function* readReplies(input: AsyncIterable<Buffer>): AsyncGenerator<Reply> {
  let chunks: Buffer[] = [];
  let size = 0;
  let waiting: Reply | undefined;
  const take = (length: number) => {
    const whole = chunks.length === 1 && chunks[0]!.length === length ? chunks[0]! : Buffer.concat(chunks, length);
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
        const png = take(reply.imageBytes!);
        // VS Code sends only a plain Uint8Array to a webview as bytes. A Buffer would arrive as JSON.
        reply.image = new Uint8Array(png.buffer, png.byteOffset, png.length);
        yield reply;
        continue;
      }
      const end = data.indexOf(10);
      if (end < 0) {
        chunks.push(data);
        size += data.length;
        break;
      }
      chunks.push(data.subarray(0, end));
      const reply = parseReply(take(size + end).toString('utf8'));
      data = data.subarray(end + 1);
      if (reply.imageBytes === undefined) yield reply;
      else waiting = reply;
    }
  }
}

// Only Rust parses the complete table. Verify the promised UTF-8 bytes before
// exposing any of it.
export function parseReply(line: string): Reply {
  const separator = line.indexOf('\x1e');
  const reply = JSON.parse(separator < 0 ? line : line.slice(0, separator));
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
    'accepted',
    'interrupting'
  ];
  const token = (value: number) => Number.isInteger(value) && value > 0 && value <= 0xffffffff;
  if (
    kinds.filter(key => key in reply).length !== 1 ||
    ('running' in reply && reply.running !== true) ||
    ('accepted' in reply && reply.accepted !== true) ||
    ('interrupting' in reply && !token(reply.interrupting)) ||
    (reply.running || 'prompt' in reply ? !token(reply.owner) : 'owner' in reply) ||
    ('prompt' in reply
      ? !token(reply.prompt) || !['code', 'input', 'debug'].includes(reply.kind) || typeof reply.question !== 'string'
      : 'kind' in reply || 'question' in reply) ||
    (reply.kind === 'debug' ? typeof reply.segment !== 'string' : 'segment' in reply) ||
    ('continuation' in reply && typeof reply.continuation !== 'boolean') ||
    ('cancelled' in reply && reply.cancelled !== true) ||
    ('turn' in reply && reply.turn !== true) ||
    ('rejected' in reply && (typeof reply.rejected !== 'string' || !reply.rejected))
  )
    throw new Error('Invalid R reply.');
  if ('scope' in reply) {
    const scope: DebugScope = reply.scope;
    if (
      reply.kind !== 'debug' ||
      !token(scope?.frame) ||
      !Array.isArray(scope.frames) ||
      scope.frame > scope.frames.length ||
      !Array.isArray(scope.objects) ||
      !scope.frames.every(
        f => typeof f?.name === 'string' && (f.line === null || token(f.line)) && Object.keys(f).length === 2
      ) ||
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
      !Number.isSafeInteger(reply.readCapacity) ||
      reply.readCapacity < 1
    )
      throw new Error('Invalid R session startup.');
  } else if (!Number.isSafeInteger(reply.id) || reply.id < 1) {
    throw new Error('Invalid R request identifier.');
  }
  if (separator >= 0 || 'tableBytes' in reply) {
    const text = line.slice(separator + 1);
    if (
      separator < 0 ||
      !text.startsWith('{') ||
      !text.endsWith('}') ||
      reply.tableBytes !== Buffer.byteLength(text) ||
      reply.result?.error !== null ||
      reply.result.table !== undefined
    )
      throw new Error('Invalid full table frame.');
    reply.tableText = text;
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
