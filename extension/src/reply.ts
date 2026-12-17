import type { Result } from './workbench';

export const protocolVersion = 2;

export type Reply<Plot = Uint8Array> = {
  v: number;
  id: number;
  session: string;
  origin?: 'user' | 'agent';
  ready?: { pid: number; version: string; plots:string };
  readCapacity?: number;
  rejected?: string;
  continuation?: boolean;
  cancelled?: boolean;
  running?: true;
  accepted?: true;
  owner?: number;
  prompt?: number;
  kind?: 'input' | 'code';
  question?: string;
  turn?: boolean;
  output: string;
  tableText?: string;
  result: Result<Plot>;
};

// Only Rust parses the complete table. Readline can emit an unfinished line
// at EOF, so verify the promised UTF-8 bytes before exposing any of it.
export function parseReply(line: string): Reply<string> {
  const separator = line.indexOf('\x1e');
  const reply = JSON.parse(separator < 0 ? line : line.slice(0, separator));
  if (reply.v !== protocolVersion || typeof reply.session !== 'string' || !/^[0-9a-f]{32}$/.test(reply.session))
    throw new Error('Invalid runtime protocol or session.');
  if ('tableText' in reply) throw new Error('Unexpected table text.');
  const kinds = ['ready','rejected','continuation','cancelled','turn','result','running','prompt','accepted'];
  const token = (value: number) => Number.isInteger(value) && value > 0 && value <= 0xffffffff;
  if (kinds.filter(key => key in reply).length !== 1 ||
      ('running' in reply && reply.running !== true) || ('accepted' in reply && reply.accepted !== true) ||
      (reply.running || 'prompt' in reply ? !token(reply.owner) : 'owner' in reply) ||
      ('prompt' in reply ? !token(reply.prompt) || !['code','input'].includes(reply.kind) ||
        typeof reply.question !== 'string' : 'kind' in reply || 'question' in reply) ||
      ('continuation' in reply && typeof reply.continuation !== 'boolean') ||
      ('cancelled' in reply && reply.cancelled !== true) || ('turn' in reply && reply.turn !== true) ||
      ('rejected' in reply && (typeof reply.rejected !== 'string' || !reply.rejected)))
    throw new Error('Invalid R reply.');
  if ('result' in reply) {
    const result = reply.result;
    if (!Number.isSafeInteger(result?.count) || result.count < 0 ||
        (result.error !== null && typeof result.error !== 'string') ||
        typeof reply.output !== 'string' || !['user','agent'].includes(reply.origin))
      throw new Error('Invalid R snapshot.');
  }
  if (reply.ready !== undefined) {
    if (typeof reply.ready?.version !== 'string' || !Number.isSafeInteger(reply.ready.pid) ||
        reply.ready.pid < 1 || !Number.isSafeInteger(reply.readCapacity) || reply.readCapacity < 1)
      throw new Error('Invalid R session startup.');
  } else if (!Number.isSafeInteger(reply.id) || reply.id < 1) {
    throw new Error('Invalid R request identifier.');
  }
  if (separator >= 0 || 'tableBytes' in reply) {
    const text = line.slice(separator + 1);
    if (separator < 0 || !text.startsWith('{') || !text.endsWith('}') ||
        reply.tableBytes !== Buffer.byteLength(text) || reply.result?.error !== null ||
        reply.result.table !== undefined) throw new Error('Invalid full table frame.');
    reply.tableText = text;
  }
  return reply;
}
