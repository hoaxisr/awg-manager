// Страница правила для тестов: пропсы по умолчанию и то, чем по ней ходят. `$app/stores` подменяет файл теста.
import { vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import type { CoreTunnel, Rule } from '../api';
import { model, rule } from '../fixtures.test-helper';
import RuleEditor from './RuleEditor.svelte';

export const TUNNELS: CoreTunnel[] = [{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' }];
export const list = (tag: string, title: string, url = `https://e.example/${tag}.srs`) =>
	({ tag, title, url, format: 'srs' as const, updateInterval: null, via: null });
export const M = model({ ruleSets: [list('tg', 'Мой Телеграм'), list('ads', 'Моя реклама')] });
export const R = rule({ domainSuffixes: ['a.example'], ruleSets: ['tg'], target: { tunnel: 't-1' } });

export function show(r: Rule | null = R, changes: Record<string, unknown> = {}) {
	const ondone = vi.fn();
	const props = {
		rule: r, model: M, base: M, state: null, nodes: null, tunnels: TUNNELS,
		ondone, oncancel: vi.fn(), ondelete: vi.fn(), onaddlist: vi.fn(), onnewgroup: vi.fn(), ...changes,
	};
	return { ondone, props, ...render(RuleEditor, { props }) };
}
export const entry = () => screen.getByRole<HTMLInputElement>('textbox', { name: 'Сайт, адрес или подсеть' });
export const type = (value: string) => fireEvent.input(entry(), { target: { value } });
export const press = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }));
export const add = () => press('Добавить');
export const done = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Готово' });
export const chips = () => screen.queryAllByRole('button', { name: /^Убрать (?!список)/ }).map((b) => b.getAttribute('aria-label')!.slice(7));
export const remove = (value: string) => press(`Убрать ${value}`);
export const radio = (name: string | RegExp) => screen.getByRole<HTMLInputElement>('radio', { name });
export const box = (name: string) => screen.getByRole<HTMLInputElement>('checkbox', { name });
export const paste = (text: string) => fireEvent.paste(entry(), { clipboardData: { getData: () => text } });
/** Что ушло по «Готово»: правило и наборы, которых в модели ещё нет. */
export const sent = (ondone: ReturnType<typeof vi.fn>) => ondone.mock.calls[0] as [Rule, string[]];
