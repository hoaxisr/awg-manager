// #730: под выбором режима захвата новичку должен быть блок и в policy-tun, и в TPROXY.
import { afterEach, describe, expect, it, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { m } from '$lib/i18n';
import type { SingboxRouterSettings, SingboxRouterStatus } from '$lib/types';

const { status, settings, empty, uiMode } = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return {
		status: writable<Partial<SingboxRouterStatus>>({ enabled: false, active: false, ruleCount: 0 }),
		settings: writable<Partial<SingboxRouterSettings>>({
			routingMode: 'tproxy',
			deviceMode: 'policy',
			policyName: 'p1',
		}),
		empty: writable<never[]>([]),
		uiMode: writable<'beginner' | 'expert'>('beginner'),
	};
});

vi.mock('$lib/stores/singboxRouter', () => ({
	singboxRouter: {
		status: { subscribe: status.subscribe },
		settings: { subscribe: settings.subscribe },
		options: { subscribe: empty.subscribe },
		loadAll: vi.fn(),
		reloadStatus: vi.fn(),
	},
}));

vi.mock('./modeStore', () => ({
	mode: { subscribe: uiMode.subscribe },
	setMode: vi.fn(),
}));

vi.mock('$lib/api/client', () => ({
	api: new Proxy({}, { get: () => vi.fn().mockResolvedValue([]) }),
}));

vi.mock('./settingsActions', async (importOriginal) => {
	const actual = await importOriginal<typeof import('./settingsActions')>();
	return { ...actual, mergeAndSaveSettings: vi.fn() };
});

import { openDrawer } from './drawerStore';
import { BYPASS_PRESETS, mergeAndSaveSettings } from './settingsActions';
import StatusDrawer from './StatusDrawer.svelte';

const patchSpy = mergeAndSaveSettings as unknown as ReturnType<typeof vi.fn>;

describe('#730 простой режим: инфо под выбором режима захвата', () => {
	beforeEach(() => {
		uiMode.set('beginner');
		openDrawer();
	});

	it('policy-tun: блок режима виден новичку', () => {
		settings.set({ routingMode: 'policy-tun', deviceMode: 'policy', policyName: 'p1' });
		render(StatusDrawer);
		expect(screen.queryByText(/Режим «Политики \+ tun»/)).not.toBeNull();
	});

	it('эксперт+tproxy: блок есть (режим — несущий элемент)', () => {
		uiMode.set('expert');
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1' });
		render(StatusDrawer);
		expect(screen.queryByText(/Какой трафик обрабатывать/)).not.toBeNull();
	});

	it('tproxy: новичку виден блок источника с переходом в настройки', () => {
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1' });
		render(StatusDrawer);
		expect(screen.queryByText(/Источник трафика/)).not.toBeNull();
		expect(screen.queryByText(/Настроить источник/)).not.toBeNull();
	});
});

describe('policy-tun: название интерфейса', () => {
	beforeEach(() => {
		patchSpy.mockClear();
		uiMode.set('beginner');
		settings.set({ routingMode: 'policy-tun', deviceMode: 'policy', policyName: 'p1' });
		openDrawer();
	});

	it('сохраняет имя по change через applyPatch({ policyTunDescription })', async () => {
		render(StatusDrawer);
		const input = screen.getByLabelText('Название интерфейса');
		await fireEvent.change(input, { target: { value: '  Awgmanager ' } });
		expect(patchSpy).toHaveBeenCalledWith({ policyTunDescription: 'Awgmanager' });
	});

	it('штатное имя сохраняется пустым', async () => {
		settings.set({
			routingMode: 'policy-tun',
			deviceMode: 'policy',
			policyName: 'p1',
			policyTunDescription: 'Awgmanager',
		});
		render(StatusDrawer);
		const input = screen.getByLabelText('Название интерфейса');
		await fireEvent.change(input, { target: { value: 'awgm policy-tun' } });
		expect(patchSpy).toHaveBeenCalledWith({ policyTunDescription: '' });
	});

	it('служебный префикс и длинное имя не уходят на бэкенд', async () => {
		render(StatusDrawer);
		const input = screen.getByLabelText('Название интерфейса');
		await fireEvent.change(input, { target: { value: 'awgm x' } });
		await fireEvent.change(input, { target: { value: 'x'.repeat(33) } });
		expect(patchSpy).not.toHaveBeenCalled();
	});

	it('набираемый текст переживает перечитывание настроек с тем же именем', async () => {
		render(StatusDrawer);
		const input = screen.getByLabelText<HTMLInputElement>('Название интерфейса');
		await fireEvent.input(input, { target: { value: 'Awg' } });
		// Автосохранение другой настройки: новый объект cfg, имя прежнее.
		settings.set({ routingMode: 'policy-tun', deviceMode: 'policy', policyName: 'p1' });
		await tick();
		expect(input.value).toBe('Awg');
	});

	it('отвергнутое бэкендом имя возвращается к сохранённому', async () => {
		patchSpy.mockRejectedValueOnce(new Error('policyTunDescription: control characters are not allowed'));
		settings.set({
			routingMode: 'policy-tun',
			deviceMode: 'policy',
			policyName: 'p1',
			policyTunDescription: 'Old',
		});
		render(StatusDrawer);
		const input = screen.getByLabelText<HTMLInputElement>('Название интерфейса');
		await fireEvent.input(input, { target: { value: 'New' } });
		await fireEvent.change(input, { target: { value: 'New' } });
		await waitFor(() => expect(input.value).toBe('Old'));
	});
});

describe('Анализ трафика: потолок UDP-NAT', () => {
	beforeEach(() => {
		patchSpy.mockClear();
		uiMode.set('expert');
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1' });
		openDrawer();
	});

	it('меняет потолок UDP-NAT через applyPatch({ udpNatMax })', async () => {
		render(StatusDrawer);
		const select = screen.getByLabelText('Потолок UDP-сессий');
		await fireEvent.change(select, { target: { value: '4096' } });
		expect(patchSpy).toHaveBeenCalledWith({ udpNatMax: 4096 });
		await fireEvent.change(select, { target: { value: '' } });
		expect(patchSpy).toHaveBeenCalledWith({ udpNatMax: undefined });
	});
});

describe('Семейства адресов (перехват IPv6)', () => {
	beforeEach(() => {
		patchSpy.mockClear();
		uiMode.set('expert');
		openDrawer();
	});

	it('TPROXY: без поля в настройках выбрано «Только IPv4», смена уходит через applyPatch', async () => {
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1' });
		render(StatusDrawer);
		const select = screen.getByLabelText<HTMLSelectElement>('Перехватывать');
		expect(select.value).toBe('ipv4_only');
		await fireEvent.change(select, { target: { value: 'both' } });
		expect(patchSpy).toHaveBeenCalledWith({ interceptFamily: 'both' });
	});

	it('TPROXY: показывает сохранённое значение', () => {
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1', interceptFamily: 'ipv6_only' });
		render(StatusDrawer);
		expect(screen.getByLabelText<HTMLSelectElement>('Перехватывать').value).toBe('ipv6_only');
	});

	it('policy-tun: выбора нет — семейства задаёт адресация tun', () => {
		settings.set({ routingMode: 'policy-tun', deviceMode: 'policy', policyName: 'p1' });
		render(StatusDrawer);
		expect(screen.queryByLabelText('Перехватывать')).toBeNull();
	});
});

describe('Семейства адресов: отказ бэкенда', () => {
	beforeEach(() => {
		patchSpy.mockClear();
		uiMode.set('expert');
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1' });
		openDrawer();
	});

	it('без пакета ip6tables выбор возвращается к сохранённому', async () => {
		patchSpy.mockRejectedValueOnce(new Error('для перехвата IPv6 нужен пакет ip6tables'));
		render(StatusDrawer);
		const select = screen.getByLabelText<HTMLSelectElement>('Перехватывать');
		await fireEvent.change(select, { target: { value: 'both' } });
		await waitFor(() => expect(select.value).toBe('ipv4_only'));
	});
});

// То же у остального, что сохраняется сразу: на экране сохранённое, а не выбор.
describe('Настройки движка: сохранение отклонено', () => {
	beforeEach(() => {
		patchSpy.mockReset();
		patchSpy.mockRejectedValue(new Error('занято'));
		uiMode.set('expert');
		settings.set({
			routingMode: 'tproxy',
			deviceMode: 'policy',
			policyName: 'p1',
			snifferEnabled: true,
			cacheFileLocation: 'tmp',
			udpTimeout: '10m0s',
			udpNatMax: 2048,
		});
		openDrawer();
	});
	afterEach(() => patchSpy.mockReset());

	it.each([
		{ id: 'ed-cache-location', pick: 'flash', saved: 'tmp' },
		{ id: 'ed-udp-timeout', pick: '5m0s', saved: '10m0s' },
		{ id: 'ed-udp-nat-max', pick: '4096', saved: '2048' },
	])('$id возвращается к сохранённому', async ({ id, pick, saved }) => {
		render(StatusDrawer);
		const select = document.getElementById(id) as HTMLSelectElement;
		await fireEvent.change(select, { target: { value: pick } });
		expect(patchSpy).toHaveBeenCalledOnce();
		await waitFor(() => expect(select.value).toBe(saved));
	});

	it.each([
		{ id: 'ed-ports-input', saved: { bypassExtraPorts: '443 TCP' }, typed: '993 TCP' },
		{ id: 'ed-subnets-input', saved: { bypassExtraSubnets: '10.0.0.0/8' }, typed: '192.168.0.0/16' },
	])('$id: добавленное исчезает, удалённое возвращается', async ({ id, saved, typed }) => {
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1', ...saved });
		render(StatusDrawer);
		const input = document.getElementById(id) as HTMLInputElement;
		const chips = () => [...input.closest('.chips-box')!.querySelectorAll('.port-chip')].map((c) => c.textContent);
		const before = chips();
		expect(before).toHaveLength(1);

		await fireEvent.input(input, { target: { value: typed } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(patchSpy).toHaveBeenCalledTimes(1);
		await waitFor(() => expect(chips()).toEqual(before));

		await fireEvent.click(input.closest('.chips-box')!.querySelector('.chip-x')!);
		expect(patchSpy).toHaveBeenCalledTimes(2);
		await waitFor(() => expect(chips()).toEqual(before));
	});

	it('отказ одного сохранения не откатывает другое, идущее одновременно', async () => {
		let accept = () => {};
		patchSpy.mockImplementationOnce(() => new Promise<void>((resolve) => (accept = resolve)));
		render(StatusDrawer);
		const family = screen.getByLabelText<HTMLSelectElement>('Перехватывать');
		const cache = document.getElementById('ed-cache-location') as HTMLSelectElement;
		await fireEvent.change(family, { target: { value: 'both' } });
		await fireEvent.change(cache, { target: { value: 'flash' } });
		await waitFor(() => expect(cache.value).toBe('tmp'));
		accept();
		await new Promise((r) => setTimeout(r));
		expect(family.value).toBe('both');
	});

	it('анализ трафика остаётся включённым', async () => {
		render(StatusDrawer);
		const row = screen.getByText(m.sb_router_status_sniff_enable()).closest('.field-row')!;
		const toggle = row.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
		await fireEvent.click(toggle);
		expect(patchSpy).toHaveBeenCalledWith({ snifferEnabled: false });
		expect(toggle.checked).toBe(true);
	});
});

// Бэкенд отвергает IPv6-подсети в исключениях, пока перехват IPv6 выключен
// (иначе запись сохранялась бы и молча ничего не делала). Поле ввода не шлёт
// заведомо отвергаемое и объясняет причину сразу.
describe('Исключения по подсетям: IPv6 только при перехвате IPv6', () => {
	beforeEach(() => {
		patchSpy.mockClear();
		uiMode.set('expert');
		openDrawer();
	});

	async function typeSubnet(value: string) {
		const input = screen.getByLabelText<HTMLInputElement>('Доп. подсети');
		await fireEvent.input(input, { target: { value } });
		await fireEvent.keyDown(input, { key: 'Enter' });
	}

	it('«Только IPv4»: IPv6-подсеть не принимается, запрос не уходит', async () => {
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1' });
		render(StatusDrawer);
		await typeSubnet('2001:db8::/48');
		expect(patchSpy).not.toHaveBeenCalled();
		expect(screen.queryByText(/IPv6-адреса действуют только при включённом перехвате IPv6/)).not.toBeNull();
	});

	it('«Только IPv4»: IPv4-подсеть принимается как раньше', async () => {
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1' });
		render(StatusDrawer);
		await typeSubnet('10.0.0.0/8');
		expect(patchSpy).toHaveBeenCalledWith({ bypassExtraSubnets: '10.0.0.0/8' });
	});

	it('«IPv4 и IPv6»: IPv6-подсеть принимается', async () => {
		settings.set({ routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1', interceptFamily: 'both' });
		render(StatusDrawer);
		await typeSubnet('2001:db8::/48');
		expect(patchSpy).toHaveBeenCalledWith({ bypassExtraSubnets: '2001:db8::/48' });
	});

	it('policy-tun: IPv6-подсеть не принимается даже при сохранённом «IPv4 и IPv6»', async () => {
		settings.set({ routingMode: 'policy-tun', deviceMode: 'policy', policyName: 'p1', interceptFamily: 'both' });
		render(StatusDrawer);
		await typeSubnet('2001:db8::/48');
		expect(patchSpy).not.toHaveBeenCalled();
	});

	// Дровер управляет только tproxy и policy-tun, и при сохранённом fakeip-tun
	// его целевой режим — tproxy. Бэкенд судит по сохранённому режиму: v6-слоя
	// в fakeip-tun нет, подсеть он отвергнет.
	it('fakeip-tun: IPv6-подсеть не принимается даже при сохранённом «IPv4 и IPv6»', async () => {
		settings.set({ routingMode: 'fakeip-tun', deviceMode: 'policy', policyName: 'p1', interceptFamily: 'both' });
		render(StatusDrawer);
		await typeSubnet('2001:db8::/48');
		expect(patchSpy).not.toHaveBeenCalled();
		// Отказ, а не потерянный ввод: поле объясняет причину.
		expect(screen.queryByText(/IPv6-адреса действуют только при включённом перехвате IPv6/)).not.toBeNull();
	});

	it('оставшаяся IPv6-подсеть при выключенном перехвате видна и помечена недействующей', () => {
		settings.set({
			routingMode: 'tproxy',
			deviceMode: 'policy',
			policyName: 'p1',
			bypassExtraSubnets: '10.0.0.0/8, 2001:db8::/48',
		});
		render(StatusDrawer);
		const inert = screen.getByText('2001:db8::/48', { exact: false }).closest('.port-chip');
		expect(inert?.classList.contains('inert')).toBe(true);
		expect(inert?.getAttribute('title')).toBe('Не действует: перехват IPv6 выключен');
		const live = screen.getByText('10.0.0.0/8', { exact: false }).closest('.port-chip');
		expect(live?.classList.contains('inert')).toBe(false);
	});
});

describe('Исключения: правки подряд', () => {
	const answers: Array<(ok: boolean) => void> = [];
	const base = { routingMode: 'tproxy', deviceMode: 'policy', policyName: 'p1' } as const;

	beforeEach(() => {
		answers.length = 0;
		patchSpy.mockReset();
		// Как настоящее сохранение: записанное видно в настройках до ответа.
		patchSpy.mockImplementation(
			(patch: Partial<SingboxRouterSettings>) =>
				new Promise<void>((resolve, reject) =>
					answers.push((ok) => {
						if (!ok) return reject(new Error('занято'));
						settings.update((s) => ({ ...s, ...patch }));
						resolve();
					}),
				),
		);
		uiMode.set('expert');
		settings.set(base);
		openDrawer();
	});
	afterEach(() => patchSpy.mockReset());

	async function answer(n: number, ok: boolean) {
		await waitFor(() => expect(answers).toHaveLength(n + 1));
		answers[n](ok);
		await new Promise((r) => setTimeout(r));
	}

	it.each([
		{ name: 'оба нажатия дошли', ok: true, left: ['l2tp', 'ntp'] },
		{ name: 'отказ первого убирает только его', ok: false, left: ['ntp'] },
	])('готовые исключения: $name', async ({ ok, left }) => {
		render(StatusDrawer);
		const button = (id: string) =>
			screen.getByText(BYPASS_PRESETS.find((p) => p.id === id)!.label).closest('button')!;
		const active = () => ['l2tp', 'ntp'].filter((id) => button(id).classList.contains('active'));
		await fireEvent.click(button('l2tp'));
		await fireEvent.click(button('ntp'));
		expect(active()).toEqual(['l2tp', 'ntp']);
		await answer(0, ok);
		expect(active()).toEqual(left);
		await answer(1, true);
		expect(active()).toEqual(left);
		expect(patchSpy).toHaveBeenLastCalledWith({ bypassPresets: left });
	});

	describe.each([
		{ id: 'ed-ports-input', key: 'bypassExtraPorts', typed: ['1 TCP', '2 TCP', '3 TCP'], shown: ['1/TCP', '2/TCP', '3/TCP'] },
		{
			id: 'ed-subnets-input',
			key: 'bypassExtraSubnets',
			typed: ['10.1.0.0/16', '10.2.0.0/16', '10.3.0.0/16'],
			shown: ['10.1.0.0/16', '10.2.0.0/16', '10.3.0.0/16'],
		},
	])('$id', ({ id, key, typed, shown }) => {
		const chips = () =>
			[...document.getElementById(id)!.closest('.chips-box')!.querySelectorAll('.port-chip')].map((c) =>
				c.textContent!.replace('✕', '').trim(),
			);

		async function typeAll() {
			render(StatusDrawer);
			const input = document.getElementById(id) as HTMLInputElement;
			for (const value of typed) {
				await fireEvent.input(input, { target: { value } });
				await fireEvent.keyDown(input, { key: 'Enter' });
			}
			expect(chips()).toEqual(shown);
		}

		it('записанная ранняя правка не прячет более поздние', async () => {
			await typeAll();
			for (const n of [0, 1, 2]) {
				await answer(n, true);
				expect(chips()).toEqual(shown);
			}
			expect(patchSpy).toHaveBeenLastCalledWith({ [key]: typed.join(', ') });
		});

		it('отказ убирает только свою правку, остальные записываются', async () => {
			await typeAll();
			await answer(0, false);
			expect(chips()).toEqual(shown.slice(1));
			await answer(1, true);
			await answer(2, true);
			expect(chips()).toEqual(shown.slice(1));
			expect(patchSpy).toHaveBeenLastCalledWith({ [key]: typed.slice(1).join(', ') });
		});
	});
});
