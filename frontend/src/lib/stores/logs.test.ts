import { afterEach, describe, expect, it, vi } from 'vitest';
import type { LogEntry, Logs, LogsEvent } from '$lib/api/logs';
import { fakeStream } from './fakeStream';

const get = vi.fn();
vi.mock('$lib/api/events', async () => (await import('./fakeStream')).eventsMock);
vi.mock('$lib/api/logs', () => ({ getLogs: () => get() }));

import { logs, merge } from './logs.svelte';

const entry = (id: number, rev = id, count = 1): LogEntry => ({ id, rev, at: 1, lastAt: 1, count, level: 'I', source: 'core', area: 'main', text: `${id}` });
const event = (rev: number, entries: LogEntry[], cleared = false): LogsEvent => ({ rev, entries, cleared });
const base: Logs = { rev: 2, entries: [entry(2), entry(1)] };
const shape = (l: Logs) => l.entries.map((e) => [e.id, e.count]);

let stop = () => {};
afterEach(() => stop());

describe('merge', () => {
	// Мутации: повтор — новой строкой; новое снизу.
	it('новое сверху, повтор — на прежнем месте', () => {
		const next = merge(base, event(5, [entry(1, 3, 2), entry(4), entry(5)]));
		expect(shape(next)).toEqual([[5, 1], [4, 1], [2, 1], [1, 2]]);
		expect(next.rev).toBe(5);
	});

	// Мутация: без сверки `rev` — очистка до ответа ручки стёрла бы записи, пришедшие с ним.
	it('событие, которое уже в ответе, пропускается', () => {
		expect(merge(base, event(2, [entry(1)], true))).toBe(base);
	});

	it('очистка убирает прежнее, но не то, что после неё', () => {
		expect(shape(merge(base, event(4, [entry(4)], true)))).toEqual([[4, 1]]);
	});

	// Мутация: без предела — вкладка растёт сутками.
	it('старое сверх предела уходит', () => {
		const old = { rev: 5000, entries: Array.from({ length: 5000 }, (_, i) => entry(5000 - i)) };
		const { entries } = merge(old, event(5001, [entry(5001)]));
		expect([entries.length, entries[0].id, entries.at(-1)!.id]).toEqual([5000, 5001, 2]);
	});
});

describe('logs', () => {
	// Мутация: события за время чтения не накладываются на ответ.
	it('событие во время чтения не теряется, после переподключения — снова целиком', async () => {
		let answer!: (v: Logs) => void;
		get.mockReturnValue(new Promise((r) => (answer = r)));
		stop = logs.watch();
		fakeStream.emit('log', event(3, [entry(3)]));
		answer(base);
		await vi.waitFor(() => expect(logs.data && shape(logs.data)).toEqual([[3, 1], [2, 1], [1, 1]]));
		get.mockResolvedValue({ rev: 1, entries: [entry(1)] });
		fakeStream.emit('connected', {});
		await vi.waitFor(() => expect(shape(logs.data!)).toEqual([[1, 1]]));
	});
});
