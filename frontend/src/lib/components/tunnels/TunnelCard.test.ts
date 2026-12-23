import { describe, it, expect, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import TunnelCard from './TunnelCard.svelte';
import type { TunnelListItem } from '$lib/types';

// Карточка в $effect проверяет связность и тянет историю трафика — без мока
// это сетевые ошибки в консоли теста.
vi.mock('$lib/api/client', () => ({
	api: {
		checkConnectivity: vi.fn().mockResolvedValue({ connected: true, latency: 10 }),
		getTraffic: vi.fn().mockResolvedValue({ points: [] }),
	},
}));

const base: TunnelListItem = {
	id: 'awg1',
	name: 'NL Amsterdam',
	type: 'amneziawg',
	status: 'running',
	enabled: true,
	endpoint: 'nl.example:51820',
	address: '10.0.0.2/32',
	interfaceName: 'nwg1',
	pingCheck: { status: 'alive', restartCount: 0, failCount: 0, failThreshold: 3 },
};

describe('TunnelCard: разновидность обфускатора', () => {
	it('бейдж Phobos у туннеля с flavor=phobos', () => {
		render(TunnelCard, {
			props: {
				tunnel: {
					...base,
					obfuscator: { flavor: 'phobos', target: 'vpn.example:51824', localPort: 39000 },
				},
			},
		});
		expect(screen.getByText('Phobos')).toBeTruthy();
	});

	it('пометка о снятом clusterM видна, пока сервер её не сбросил', () => {
		render(TunnelCard, { props: { tunnel: { ...base, obfuscatorRemoved: 'clusterm' } } });
		expect(screen.getByText('ClusterM удалён')).toBeTruthy();
	});

	it('без обфускатора бейджа разновидности нет', () => {
		render(TunnelCard, { props: { tunnel: base } });
		expect(screen.queryByText('Phobos')).toBeNull();
		expect(screen.queryByText('ClusterM удалён')).toBeNull();
	});
});

describe('TunnelCard: бэкенд релея обфускатора', () => {
	it('бейдж «ядро» при relay=kernel', () => {
		render(TunnelCard, {
			props: {
				tunnel: {
					...base,
					obfuscator: { flavor: 'phobos', target: 'vpn.example:51824', localPort: 39000, relay: 'kernel' },
				},
			},
		});
		expect(screen.getByText('ядро')).toBeTruthy();
	});

	it('без бейджа при relay=process', () => {
		render(TunnelCard, {
			props: {
				tunnel: {
					...base,
					obfuscator: { flavor: 'phobos', target: 'vpn.example:51824', localPort: 39000, relay: 'process' },
				},
			},
		});
		expect(screen.queryByText('ядро')).toBeNull();
	});
});

describe('TunnelCard: причина состояния broken', () => {
	it('причина вытесняет общее «Сломан»', () => {
		render(TunnelCard, {
			props: {
				tunnel: { ...base, status: 'broken', statusDetails: 'обфускатор не запущен' },
			},
		});
		expect(screen.getByText('обфускатор не запущен')).toBeTruthy();
		expect(screen.queryByText('Сломан')).toBeNull();
	});

	it('без причины остаётся «Сломан»', () => {
		render(TunnelCard, { props: { tunnel: { ...base, status: 'broken' } } });
		expect(screen.getByText('Сломан')).toBeTruthy();
	});
});

// Откат неудавшегося старта по существующей записи оставляет её down при
// включённом туннеле: бэкенд отдаёт status=disabled, enabled=true. Подпись —
// как у needs_start: подсказка статуса (видимая) и метка точки статуса.
// Мутации «disabled → без подсказки» и «→ всегда Выключен» → красный.
describe('TunnelCard: включён, но не запустился', () => {
	const label = 'Не запустился — перезапустите туннель';

	it('status=disabled при enabled=true — подпись «не запустился» (компактный вид)', () => {
		render(TunnelCard, { props: { tunnel: { ...base, status: 'disabled', enabled: true }, view: 'compact' } });
		expect(screen.getByText(label)).toBeTruthy();
		expect(screen.queryByLabelText('Выключен')).toBeNull();
	});

	it('то же в плотном виде — метка точки статуса', () => {
		render(TunnelCard, { props: { tunnel: { ...base, status: 'disabled', enabled: true }, view: 'list' } });
		expect(screen.getByLabelText(label)).toBeTruthy();
		expect(screen.queryByLabelText('Выключен')).toBeNull();
	});

	it('status=disabled при enabled=false — «Выключен», без подписи', () => {
		render(TunnelCard, { props: { tunnel: { ...base, status: 'disabled', enabled: false }, view: 'list' } });
		expect(screen.getByLabelText('Выключен')).toBeTruthy();
		expect(screen.queryByText(label)).toBeNull();
		expect(screen.queryByLabelText(label)).toBeNull();
	});
});

describe('TunnelCard: метка автопилота WARP', () => {
	it('показывает бейдж автопилота со ссылкой на диагностики и тултипом', () => {
		render(TunnelCard, {
			props: {
				tunnel: {
					...base,
					warpAutopilot: { profileId: 'p1', profileName: 'WARP HEL', state: 'ok' },
				},
			},
		});
		const link = screen.getByRole('link', { name: 'автопилот' });
		expect(link.getAttribute('href')).toBe('/diagnostics?tab=warpscout');
		expect(link.getAttribute('title')).toBe('Автопилот WARP (профиль «WARP HEL»): связь в норме');
	});

	it('без warpAutopilot бейдж не рендерится', () => {
		render(TunnelCard, { props: { tunnel: base } });
		expect(screen.queryByText('автопилот')).toBeNull();
	});
});

describe('TunnelCard: переключатель', () => {
	it('показывает статус туннеля, а не щелчок: после отказа роутера он на месте', async () => {
		const onToggleOnOff = vi.fn();
		render(TunnelCard, { props: { tunnel: base, onToggleOnOff } });
		const toggle = screen.getAllByRole<HTMLInputElement>('checkbox')[0];
		await fireEvent.click(toggle);
		expect(onToggleOnOff).toHaveBeenCalledOnce();
		expect(toggle.checked).toBe(true);
	});
});
