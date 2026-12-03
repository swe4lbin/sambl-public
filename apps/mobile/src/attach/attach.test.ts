// Attachments: the upload request, the size cap, the message body with paths, and the outbox
// carrying a message with files across a dropped connection, a refusal and Retry, to a
// conversation whose agent has no pane (asleep or not started).
import { createClient, PROTOCOL_VERSION, type UploadRequest } from '@/api/client';
import { threadItems } from '@/chat/model';
import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync, type HomeSyncDeps } from '@/sync/home-sync';
import { messageCommand, Outbox } from '@/sync/outbox';
import { memoryKv } from '@/test-utils';
import { addPicked } from './hooks';
import { ATTACHED_HEADER, bodyWithPaths, chatImagePath, fileName, maxBytes, quotePath, refusal, splitBody, type PickedFile } from './model';

const photo = (name = 'IMG_0001.jpg', size = 1_200_000): PickedFile => ({ uri: `file:///cache/${name}`, name, mime: 'image/jpeg', size, width: 4032, height: 3024 });
const pdf: PickedFile = { uri: 'file:///cache/report.pdf', name: 'report.pdf', mime: 'application/pdf', size: 52_000 };

describe('the upload request', () => {
  it('posts the raw file with the token, the protocol, its type and its percent-encoded name', async () => {
    const seen: UploadRequest[] = [];
    const client = createClient({
      baseUrl: 'https://desk.example.ts.net/',
      token: 'sd_test',
      fetch: async () => new Response('{}'),
      upload: async (request) => {
        seen.push(request);
        request.onProgress?.(600, 1200);
        return { status: 200, text: JSON.stringify({ path: 'C:\\data\\chat-files\\run-1\\räkning 1.pdf', name: 'räkning 1.pdf', bytes: 1200, url: '/app/attachments/run-1/r%C3%A4kning%201.pdf' }) };
      },
    });
    const progress: number[] = [];
    const up = await client.upload('/app/attachments?run=run-1', { ...pdf, name: 'räkning 1.pdf' }, (sent) => progress.push(sent));
    expect(up).toEqual({ path: 'C:\\data\\chat-files\\run-1\\räkning 1.pdf', name: 'räkning 1.pdf', bytes: 1200, url: '/app/attachments/run-1/r%C3%A4kning%201.pdf' });
    expect(progress).toEqual([600]);
    const [request] = seen;
    expect(request?.url).toBe('https://desk.example.ts.net/app/attachments?run=run-1');
    expect(request?.headers).toEqual({
      Authorization: 'Bearer sd_test',
      'X-Sambl-Protocol': String(PROTOCOL_VERSION),
      'Content-Type': 'application/pdf',
      'X-Sambl-File-Name': 'r%C3%A4kning%201.pdf',
    });
    expect(request?.file.uri).toBe('file:///cache/report.pdf');
  });

  it('turns refusals, 401 and a dropped connection into ApiErrors', async () => {
    const answers = [
      { status: 413, text: JSON.stringify({ error: 'big.jpg is too big to attach: 30 MB, the limit is 25 MB (attachment_max_mb)' }) },
      { status: 401, text: JSON.stringify({ error: 'this device is not paired' }) },
      { status: 0, text: '' },
    ];
    const onUnauthorized = jest.fn();
    const client = createClient({ baseUrl: 'https://desk.example.ts.net', token: 't', onUnauthorized, upload: async () => answers.shift()! });
    await expect(client.upload('/app/attachments?run=r', photo())).rejects.toMatchObject({ kind: 'http', status: 413, message: expect.stringContaining('the limit is 25 MB') });
    await expect(client.upload('/app/attachments?run=r', photo())).rejects.toMatchObject({ kind: 'unauthorized' });
    expect(onUnauthorized).toHaveBeenCalledTimes(1);
    await expect(client.upload('/app/attachments?run=r', photo())).rejects.toMatchObject({ kind: 'unreachable' });
  });
});

describe('the size cap and names', () => {
  it('refuses a file over the computer’s cap, all files when it is 0, and HEIC from Files', () => {
    expect(maxBytes(undefined)).toBe(25 * 1024 * 1024);
    expect(refusal(photo('a.jpg', 3_000_000), 25)).toBeNull();
    expect(refusal(photo('big.jpg', 30 * 1024 * 1024), 25)).toBe('big.jpg is too big to attach: 30 MB, the computer takes up to 25 MB.');
    expect(refusal(photo('big.jpg', 3 * 1024 * 1024), 2)).toMatch(/too big/);
    expect(refusal(photo(), 0)).toMatch(/turned off/);
    expect(refusal({ name: 'IMG_1.HEIC', mime: 'image/heic', size: 100 }, 25)).toMatch(/Photo library/);
    // No size known: the computer checks it.
    expect(refusal({ name: 'x.bin', mime: '', size: null }, 25)).toBeNull();
  });

  it('adds picked files within the cap and the count, saying what was left out', () => {
    const first = addPicked([], [photo('a.jpg'), photo('huge.jpg', 40 * 1024 * 1024), pdf], 25);
    expect(first.pending.map((f) => f.name)).toEqual(['a.jpg', 'report.pdf']);
    expect(first.notice).toMatch(/huge\.jpg is too big/);
    const full = addPicked(first.pending, Array.from({ length: 12 }, (_, i) => photo(`p${i}.jpg`)), 25);
    expect(full.pending).toHaveLength(10);
    expect(full.notice).toMatch(/At most 10/);
  });

  it('names an unnamed pick and quotes paths for the terminal line', () => {
    expect(fileName(null, 'image/jpeg', new Date(2026, 11, 1, 9, 5, 7))).toBe('photo-20261201-090507.jpg');
    expect(fileName('a/b/scan.pdf', 'application/pdf')).toBe('scan.pdf');
    expect(quotePath('C:\\work\\a.png')).toBe('C:\\work\\a.png');
    expect(quotePath('C:\\work\\my shot.png')).toBe('"C:\\work\\my shot.png"');
  });
});

describe('the message body', () => {
  it('lists the paths under a header after the text, and splits them back off', () => {
    const paths = ['C:\\Users\\me\\AppData\\Roaming\\sambl\\chat-files\\run-1\\IMG_0001.jpg', 'C:\\x\\chat-files\\run-1\\report.pdf'];
    const body = bodyWithPaths('  Look at this  ', paths);
    expect(body).toBe(`Look at this\n\n${ATTACHED_HEADER}\n${paths.join('\n')}`);
    expect(splitBody(body)).toEqual({ text: 'Look at this', paths });
    expect(splitBody(bodyWithPaths('', paths))).toEqual({ text: '', paths });
    expect(splitBody('No files')).toEqual({ text: 'No files', paths: [] });
    expect(chatImagePath(paths[0]!)).toBe('/app/attachments/run-1/IMG_0001.jpg');
    expect(chatImagePath(paths[1]!)).toBeNull();
    expect(chatImagePath('C:\\work\\sambl-scratch\\pane-1\\attachments\\a.png')).toBeNull();
  });

  it('names the files in the subject when there is no text', () => {
    const one = messageCommand({ runId: 'r', to: 'orchestrator', text: '', attachments: [photo()] }, ['C:\\x\\IMG_0001.jpg']);
    expect(one).toMatchObject({ subject: 'IMG_0001.jpg', body: `${ATTACHED_HEADER}\nC:\\x\\IMG_0001.jpg` });
    const two = messageCommand({ runId: 'r', to: 'orchestrator', text: '', attachments: [photo('a.jpg'), photo('b.jpg')] });
    expect(two).toMatchObject({ subject: '2 photos' });
  });
});

describe('the outbox with attachments', () => {
  it('keeps the files across a restart, without upload progress, and fixes the body when the last one is up', async () => {
    const kv = memoryKv();
    const outbox = new Outbox(kv, 'home', () => 1000, () => 'r1');
    const item = outbox.enqueueMessage({ runId: 'run-1', to: 'role:coordinator', text: 'See', attachments: [photo('a.jpg'), pdf] });
    const [a, b] = item.attachments!;
    outbox.progress(item.clientId, a!.id, 500);
    outbox.uploaded(item.clientId, a!.id, 'C:\\d\\chat-files\\run-1\\a.jpg');
    expect(outbox.find(item.clientId)?.command).toMatchObject({ body: 'See' });
    await outbox.flushed();
    const again = new Outbox(kv, 'home', () => 2000, () => 'r2');
    await again.load();
    const kept = again.find(item.clientId)!;
    expect(kept.attachments?.map((f) => [f.name, f.path ?? null, f.sent])).toEqual([
      ['a.jpg', 'C:\\d\\chat-files\\run-1\\a.jpg', undefined],
      ['report.pdf', null, undefined],
    ]);
    again.uploaded(item.clientId, b!.id, 'C:\\d\\chat-files\\run-1\\report.pdf');
    expect(again.find(item.clientId)?.command).toMatchObject({ body: `See\n\n${ATTACHED_HEADER}\nC:\\d\\chat-files\\run-1\\a.jpg\nC:\\d\\chat-files\\run-1\\report.pdf` });
  });
});

jest.useFakeTimers();
const settle = async (ms = 0) => {
  for (let i = 0; i < 6; i += 1) await jest.advanceTimersByTimeAsync(i === 0 ? ms : 0);
};
afterEach(() => jest.clearAllTimers());

function setup(daemon: FakeDaemon, extra: Partial<HomeSyncDeps> = {}) {
  let n = 0;
  return new HomeSync({
    homeId: daemon.name,
    baseUrl: `https://${daemon.name}.example.ts.net`,
    token: async () => `token-${daemon.name}`,
    kv: memoryKv(),
    transport: daemon.transport,
    fetch: daemon.fetch,
    upload: daemon.upload,
    newId: () => `r${++n}`,
    ...extra,
  });
}

describe('sending a message with files', () => {
  // The Coordinator asleep: the conversation has a recipient but no live agent, so no pane.
  const coordinator = (daemon: FakeDaemon) => {
    daemon.conversations = [{ run_id: 'run-role', title: 'Coordinator', kind: 'role', workspace_id: 'w', recipient: 'role:coordinator', agent_id: null }];
    daemon.uploadRuns = new Set(['run-role']);
    return daemon;
  };

  it('uploads into the run’s chat files (no pane needed) and sends the paths in the body', async () => {
    const daemon = coordinator(new FakeDaemon());
    const sync = setup(daemon);
    await sync.start();
    await settle();
    const item = sync.sendMessage({ runId: 'run-role', to: 'role:coordinator', text: 'The bug', attachments: [photo('shot.jpg')] });
    await settle();
    expect(daemon.uploads).toEqual([expect.objectContaining({ url: 'https://home.example.ts.net/app/attachments?run=run-role', name: 'shot.jpg', saved: true })]);
    expect(daemon.commands.at(-1)).toMatchObject({ kind: 'message-send', to: 'role:coordinator', body: `The bug\n\n${ATTACHED_HEADER}\nC:\\Sambl\\chat-files\\run-role\\shot.jpg` });
    const sent = sync.outbox.find(item.clientId)!;
    expect(sent.state).not.toBe('failed');
    expect(sent.attachments?.[0]).toMatchObject({ path: 'C:\\Sambl\\chat-files\\run-role\\shot.jpg', url: '/app/attachments/run-role/shot.jpg' });
    // The bubble shows the phone's own copy of the image and the text without the paths.
    const line = threadItems({ state: sync.getState(), runId: 'run-role', recipient: 'role:coordinator', conversation: null, seenAtOpen: null, now: Date.now() }).find((i) => i.kind === 'line');
    expect(line).toMatchObject({ text: 'The bug', attachments: [expect.objectContaining({ name: 'shot.jpg', image: true, localUri: 'file:///cache/shot.jpg', uploaded: true })] });
    sync.stop();
  });

  it('keeps a file through a dropped upload and uploads only what did not arrive', async () => {
    const daemon = coordinator(new FakeDaemon());
    const sync = setup(daemon);
    await sync.start();
    await settle();
    daemon.dropUploads = 1;
    const item = sync.sendMessage({ runId: 'run-role', to: 'role:coordinator', text: '', attachments: [photo('a.jpg'), photo('b.jpg')] });
    await settle();
    // a.jpg was cut off: the message waits in the outbox, nothing was sent.
    expect(sync.outbox.find(item.clientId)?.state).toBe('queued');
    expect(daemon.commands.filter((c) => c.kind === 'message-send')).toHaveLength(0);
    // The engine reconnects and goes again.
    await settle(60_000);
    const done = sync.outbox.find(item.clientId)!;
    expect(done.attachments?.every((a) => a.path)).toBe(true);
    expect(daemon.uploads.map((u) => [u.name, u.saved])).toEqual([['a.jpg', false], ['a.jpg', true], ['b.jpg', true]]);
    expect(daemon.commands.filter((c) => c.kind === 'message-send')).toHaveLength(1);
    expect(daemon.commands.at(-1)).toMatchObject({ subject: '2 photos' });
    sync.stop();
  });

  it('fails on a refusal with the computer’s reason, and Retry sends it after the fix', async () => {
    const daemon = coordinator(new FakeDaemon());
    const sync = setup(daemon);
    await sync.start();
    await settle();
    daemon.refuseUploads = { status: 413, error: 'big.jpg is too big to attach: 30 MB, the limit is 25 MB (attachment_max_mb)' };
    const item = sync.sendMessage({ runId: 'run-role', to: 'role:coordinator', text: 'x', attachments: [photo('big.jpg', null as never)] });
    await settle();
    expect(sync.outbox.find(item.clientId)).toMatchObject({ state: 'failed', error: expect.stringContaining('the limit is 25 MB') });
    daemon.refuseUploads = null;
    sync.retrySend(item.clientId);
    await settle();
    expect(sync.outbox.find(item.clientId)?.state).not.toBe('failed');
    expect(daemon.commands.filter((c) => c.kind === 'message-send')).toHaveLength(1);
    sync.stop();
  });

  it('says the computer’s Sambl is too old when the upload route is unknown', async () => {
    const daemon = coordinator(new FakeDaemon());
    const sync = setup(daemon);
    await sync.start();
    await settle();
    daemon.refuseUploads = { status: 404, error: 'not found' };
    const item = sync.sendMessage({ runId: 'run-role', to: 'role:coordinator', text: 'x', attachments: [photo()] });
    await settle();
    expect(sync.outbox.find(item.clientId)).toMatchObject({ state: 'failed', error: expect.stringMatching(/too old for attachments/) });
    sync.stop();
  });
});
