import { beforeEach, describe, expect, it, vi } from 'vitest';
import { EventsStore, PAGE, trimHeld } from './events.svelte';
import type { JournalEvent } from './journalApi';

const h = vi.hoisted(() => ({ get: vi.fn() }));
vi.mock('./api', () => ({ v1: { get: h.get } }));

const log = (seq: number, level = 'info'): JournalEvent => ({ seq, at: seq, kind: 'log', level: level as 'info', source: 'fircd', message: `${seq}` });
const res = (events: JournalEvent[], boot = 'a', next = events.at(-1)?.seq ?? 0) => ({ events, next, boot });
const seqs = (store: EventsStore) => store.events.map((e) => e.seq);
const asked = () => h.get.mock.calls.map(([path]) => path);

beforeEach(() => vi.resetAllMocks());

describe('события fircd', () => {
	// Мутации: читать всегда с нуля; сдвигать курсор по пустому ответу.
	it('continues from the cursor, an empty answer does not move it', async () => {
		h.get.mockResolvedValueOnce(res([log(1), log(2)])).mockResolvedValueOnce(res([], 'a', 0)).mockResolvedValue(res([log(3)]));
		const store = new EventsStore();
		await store.load();
		await store.load();
		await store.load();
		expect(asked()).toEqual(['/system/events?since=0', '/system/events?since=2', '/system/events?since=2']);
		expect(seqs(store)).toEqual([1, 2, 3]);
	});

	// Мутация: не сбрасывать при смене `boot` — старые события остаются.
	it('a restarted daemon drops the events and the cursor', async () => {
		h.get.mockResolvedValueOnce(res([log(1), log(2)])).mockResolvedValueOnce(res([log(3)], 'b')).mockResolvedValue(res([log(1)], 'b'));
		const store = new EventsStore();
		await store.load();
		await store.load();
		expect(asked()).toEqual(['/system/events?since=0', '/system/events?since=2', '/system/events?since=0']);
		expect(seqs(store)).toEqual([1]);
	});

	// Мутация: остановиться после первой полной страницы.
	it('reads on while the answer is a full page', async () => {
		const page = Array.from({ length: PAGE }, (_, i) => log(i + 1));
		h.get.mockResolvedValueOnce(res(page)).mockResolvedValue(res([log(PAGE + 1)]));
		const store = new EventsStore();
		await store.load();
		expect(asked()).toEqual(['/system/events?since=0', `/system/events?since=${PAGE}`]);
	});

	// Мутации: читать вторым запросом рядом (события удвоятся); забыть повод, пришедший во время чтения.
	it('a reason during a read asks again after it, not beside it', async () => {
		let answer!: (v: unknown) => void;
		h.get.mockReturnValueOnce(new Promise((r) => (answer = r))).mockResolvedValue(res([log(2)]));
		const store = new EventsStore();
		const first = store.load();
		const second = store.load();
		expect(h.get).toHaveBeenCalledOnce();
		answer(res([log(1)]));
		await Promise.all([first, second]);
		expect(asked()).toEqual(['/system/events?since=0', '/system/events?since=1']);
		expect(seqs(store)).toEqual([1, 2]);
	});

	it('keeps what was read through a failure', async () => {
		h.get.mockResolvedValueOnce(res([log(1)])).mockRejectedValueOnce(new Error('x'));
		const store = new EventsStore();
		await store.load();
		await store.load();
		expect(store.error).toBeInstanceOf(Error);
		expect(seqs(store)).toEqual([1]);
	});

	// Мутации: не обрезать; один общий предел — поток DNS вытесняет строки службы; держать старые.
	it('holds as much as the daemon rings, newest first to stay', () => {
		const dns = Array.from({ length: 5000 }, (_, i) => ({ seq: i + 100, kind: 'dns' }) as JournalEvent);
		const kept = trimHeld([log(1, 'warn'), log(2), ...dns]);
		expect(kept).toHaveLength(2 + 4096);
		expect(kept.slice(0, 3).map((e) => e.seq)).toEqual([1, 2, 100 + 5000 - 4096]);
		expect(trimHeld(Array.from({ length: 600 }, (_, i) => log(i))).at(0)!.seq).toBe(88);
	});
});
