import { describe, it, expect, vi, beforeEach } from 'vitest';
import rowSource from './TunnelRow.svelte?raw';
import nameSource from './TunnelName.svelte?raw';
import cellsSource from './TunnelCells.svelte?raw';
import { phoneBlock, phoneGrid, ruleFor } from '$lib/test-utils/cssRules';
import { copyToClipboard } from '$lib/utils/clipboard';
import { notifications } from '$lib/stores/notifications';
import { m } from '$lib/i18n';
import { render, screen, fireEvent } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import TunnelTable from './TunnelTable.svelte';
import type { TunnelColumn, TunnelRowView } from './types';

vi.mock('$lib/utils/clipboard', () => ({ copyToClipboard: vi.fn(async () => true) }));

const columns: TunnelColumn[] = [
	{ id: 'type', label: 'Тип', sortKey: 'type' },
	{ id: 'server', label: 'Сервер' },
	{ id: 'state', label: 'Состояние', sortKey: 'state' },
	{ id: 'traffic', label: 'Трафик' },
];

// Телефонная сетка: строка задаёт области, ячейки колонок встают в них.
const gridSource = `@container (max-width: 760px) {${phoneBlock(rowSource)}${phoneBlock(cellsSource)}}`;

function row(over: Partial<TunnelRowView> = {}): TunnelRowView {
	return {
		key: 'a',
		name: 'NL Amsterdam',
		onopen: vi.fn(),
		toggle: { checked: true, onchange: vi.fn() },
		type: 'AmneziaWG 2.0',
		typeSub: 'ядро',
		server: { host: 'nl.example', port: '51820', hidden: false, ontoggle: vi.fn() },
		state: { label: 'Подключён', tone: 'success' },
		traffic: '↓ 12 Мбит/с ↑ 1 Мбит/с',
		...over,
	};
}

function mount(rows: TunnelRowView[], extra: Record<string, unknown> = {}) {
	return render(TunnelTable, { props: { columns, rows, ariaLabel: 'Туннели', ...extra } });
}

describe('TunnelTable', () => {
	it('значки у имени: «Не для политик доступа» и автопилот WARP', () => {
		mount([row({ notDefaultRoute: true, warpAutopilot: { state: 'degraded' } as TunnelRowView['warpAutopilot'] })]);
		expect(screen.getByText('Не для политик доступа')).toBeTruthy();
		expect(document.querySelector('a.warp-autopilot-badge')).toBeTruthy();
	});

	it('без флагов значков нет', () => {
		mount([row()]);
		expect(screen.queryByText('Не для политик доступа')).toBeNull();
		expect(document.querySelector('a.warp-autopilot-badge')).toBeNull();
	});

	it('рисует заголовки колонок и строку', () => {
		mount([row()]);
		const heads = screen.getAllByRole('columnheader').map((h) => h.textContent);
		for (const l of ['Тип', 'Сервер', 'Состояние', 'Трафик']) {
			expect(heads.some((t) => t?.includes(l))).toBe(true);
		}
		expect(screen.getByText('NL Amsterdam')).toBeTruthy();
		expect(screen.getByText('AmneziaWG 2.0')).toBeTruthy();
		expect(screen.getByText('nl.example:51820')).toBeTruthy();
		expect(screen.getByText('Подключён')).toBeTruthy();
		expect(document.querySelector('td.col-traffic')!.textContent).toBe('↓\u00a012\u00a0Мбит/с ↑\u00a01\u00a0Мбит/с');
	});

	it('переключатель вызывает onchange и уважает disabled', async () => {
		const onchange = vi.fn();
		const { unmount } = mount([row({ toggle: { checked: false, onchange } })]);
		await fireEvent.click(screen.getByRole('checkbox'));
		expect(onchange).toHaveBeenCalledTimes(1);
		unmount();

		const off = vi.fn();
		mount([row({ toggle: { checked: false, disabled: true, onchange: off } })]);
		await fireEvent.click(screen.getByRole('checkbox'));
		expect(off).not.toHaveBeenCalled();
	});

	it('без toggle переключателя нет', () => {
		mount([row({ toggle: undefined })]);
		expect(screen.queryByRole('checkbox')).toBeNull();
	});

	it('имя вызывает onopen', async () => {
		const onopen = vi.fn();
		mount([row({ onopen })]);
		await fireEvent.click(screen.getByRole('button', { name: 'NL Amsterdam' }));
		expect(onopen).toHaveBeenCalledTimes(1);
	});

	it('href: имя — ссылка в карточку, а не кнопка', () => {
		mount([row({ href: '/tunnels/a', onopen: undefined })]);
		expect(screen.getByRole('link', { name: 'NL Amsterdam' }).getAttribute('href')).toBe('/tunnels/a');
		expect(screen.queryByRole('button', { name: 'NL Amsterdam' })).toBeNull();
	});

	it('пинг: значение в своей колонке, нажатие измеряет заново', async () => {
		const onclick = vi.fn();
		const ping = { label: '45 мс', state: 'ok', title: 't', checking: false, onclick } as const;
		mount([row({ ping }), row({ key: 'b', name: 'B' })], { columns: [...columns, { id: 'ping', label: 'Пинг' }] });
		const [withPing, without] = document.querySelectorAll('td.col-ping');
		expect(withPing.textContent).toContain('45 мс');
		expect(without.textContent!.trim()).toBe('');
		await fireEvent.click(withPing.querySelector('button')!);
		expect(onclick).toHaveBeenCalledOnce();
	});

	it('состояние: пояснение после подписи', () => {
		mount([row({ state: { label: 'Нет связи', tone: 'danger', sub: 'сервер не отвечает' } })]);
		expect(document.querySelector('td.col-state')!.textContent!.replace(/\u00a0/g, ' ')).toBe('Нет связи · сервер не отвечает');
	});

	it('телефон: состояние — своей строкой во всю ширину', () => {
		mount([row()]);
		const { areas } = phoneGrid(gridSource, document.querySelector('tbody tr')!);
		expect(areas).toMatch(/'toggle state state menu'/);
	});

	it('меню открывается и закрывается', async () => {
		const menu = createRawSnippet<[TunnelRowView, () => void]>((_r, close) => ({
			render: () => '<div><span>пункт меню</span><button id="close-it">x</button></div>',
			setup: (el) => {
				el.querySelector('#close-it')!.addEventListener('click', () => close()());
			},
		}));
		mount([row()], { menu });
		expect(screen.queryByText('пункт меню')).toBeNull();
		const trigger = screen.getByRole('button', { name: 'Действия' });
		expect(trigger.getAttribute('aria-expanded')).toBe('false');
		await fireEvent.click(trigger);
		expect(screen.getByText('пункт меню')).toBeTruthy();
		expect(trigger.getAttribute('aria-expanded')).toBe('true');
		await fireEvent.click(document.getElementById('close-it')!);
		expect(screen.queryByText('пункт меню')).toBeNull();
	});

	it('Escape закрывает меню', async () => {
		const menu = createRawSnippet<[TunnelRowView, () => void]>(() => ({
			render: () => '<span>пункт меню</span>',
		}));
		mount([row()], { menu });
		await fireEvent.click(screen.getByRole('button', { name: 'Действия' }));
		expect(screen.getByText('пункт меню')).toBeTruthy();
		await fireEvent.keyDown(document, { key: 'Escape' });
		expect(screen.queryByText('пункт меню')).toBeNull();
	});

	it('сервер скрыт: адреса нет в DOM, кнопка показа вызывает ontoggle', async () => {
		const ontoggle = vi.fn();
		mount([row({ server: { host: 'nl.example', port: '51820', hidden: true, ontoggle } })]);
		expect(screen.queryByText(/nl\.example/)).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Показать' }));
		expect(ontoggle).toHaveBeenCalledTimes(1);
	});

	it('строка для телефона: .row-line1 и .row-line2', () => {
		const { container } = mount([row()]);
		const l1 = Array.from(container.querySelectorAll('.row-line1')).map((e) => e.textContent);
		const l2 = Array.from(container.querySelectorAll('.row-line2')).map((e) => e.textContent);
		expect(l1.join(' ')).toContain('NL Amsterdam');
		expect(l1.join(' ')).toContain('Подключён');
		expect(l2.join(' ')).toContain('AmneziaWG 2.0');
		expect(l2.join(' ').replace(/\u00a0/g, ' ')).toContain('↓ 12 Мбит/с');
	});

	// Стенд 390 px: «↓ 0 бит/с ↑ 0 бит/с» рвалось внутри значения («бит/» | «с»):
	// перенос возможен только между значениями.
	it('скорость: каждое значение не рвётся, перенос только между ↓ и ↑', () => {
		mount([row({ traffic: '↓ 0 бит/с ↑ 0 бит/с' })]);
		const parts = [...document.querySelectorAll('td.col-traffic .rate-part')];
		expect(parts.map((p) => p.textContent)).toEqual(['↓\u00a00\u00a0бит/с', '↑\u00a00\u00a0бит/с']);
		expect(ruleFor(cellsSource, '.rate-part', parts[0])).toMatch(/white-space:\s*nowrap/);
		expect(document.querySelector('td.col-traffic')!.textContent).toBe('↓\u00a00\u00a0бит/с ↑\u00a00\u00a0бит/с');
	});

	it('клик по заголовку с sortKey вызывает onsort(sortKey)', async () => {
		const onsort = vi.fn();
		mount([row()], { onsort });
		await fireEvent.click(screen.getByRole('button', { name: /Тип/ }));
		expect(onsort).toHaveBeenCalledWith('type');
	});

	it('nameSortKey: заголовок «Имя» сортирует', async () => {
		const onsort = vi.fn();
		mount([row()], { onsort, nameSortKey: 'name' });
		await fireEvent.click(screen.getByRole('button', { name: /Имя/ }));
		expect(onsort).toHaveBeenCalledWith('name');
	});

	it('открытие меню другой строки закрывает первое', async () => {
		const menu = createRawSnippet<[TunnelRowView, () => void]>((r) => ({
			render: () => `<span>меню ${r().key}</span>`,
		}));
		mount([row({ key: 'a' }), row({ key: 'b', name: 'Other' })], { menu });
		const [btnA, btnB] = screen.getAllByRole('button', { name: 'Действия' });
		await fireEvent.click(btnA);
		expect(screen.getByText('меню a')).toBeTruthy();
		await fireEvent.click(btnB);
		expect(screen.queryByText('меню a')).toBeNull();
		expect(screen.getByText('меню b')).toBeTruthy();
	});

	it('рисует текстовую колонку по key', () => {
		render(TunnelTable, {
			props: {
				columns: [{ id: 'text', key: 'servers', label: 'Серверов' }],
				rows: [row({ cells: { servers: '24' } })],
				ariaLabel: 'Туннели',
			},
		});
		expect(screen.getAllByRole('columnheader').some((h) => h.textContent?.includes('Серверов'))).toBe(true);
		expect(screen.getByText('24')).toBeTruthy();
	});

	it('раскрытие: стрелка зовёт ontoggle, open рисует expansion', async () => {
		const ontoggle = vi.fn();
		const expansion = createRawSnippet(() => ({ render: () => '<span>внутри</span>' }));
		const view = mount([row({ expand: { open: false, ontoggle } })], { expansion });
		await fireEvent.click(screen.getByRole('button', { expanded: false }));
		expect(ontoggle).toHaveBeenCalledOnce();
		expect(screen.queryByText('внутри')).toBeNull();
		view.unmount();
		mount([row({ expand: { open: true, ontoggle } })], { expansion });
		expect(screen.getByRole('button', { expanded: true })).toBeTruthy();
		expect(screen.getByText('внутри')).toBeTruthy();
	});

	it('без expand стрелки нет', () => {
		mount([row()]);
		expect(screen.queryByRole('button', { expanded: false })).toBeNull();
	});

	it('неизвестная колонка не рисуется как трафик', () => {
		// Тип такую колонку не пропустит; проверяем рантайм-ветку на случай данных извне.
		const bogus = { id: 'bogus', label: 'X' } as unknown as TunnelColumn;
		render(TunnelTable, {
			props: {
				columns: [{ id: 'type', label: 'Тип' }, bogus],
				rows: [row()],
				ariaLabel: 'Туннели',
			},
		});
		expect(screen.queryByText('↓ 12 Мбит/с ↑ 1 Мбит/с')).toBeNull();
	});

	it('стрелка раскрытия называет строку и ссылается на строку раскрытия', async () => {
		const expansion = createRawSnippet(() => ({ render: () => '<span>внутри</span>' }));
		const view = mount([row({ expand: { open: false, ontoggle: vi.fn() } })], { expansion });
		const closed = screen.getByRole('button', { expanded: false });
		expect(closed.getAttribute('aria-label')).toBe('Развернуть NL Amsterdam');
		expect(closed.getAttribute('aria-controls')).toBeNull();
		view.unmount();
		mount([row({ expand: { open: true, ontoggle: vi.fn() } })], { expansion });
		const open = screen.getByRole('button', { expanded: true });
		expect(open.getAttribute('aria-label')).toBe('Свернуть NL Amsterdam');
		const target = document.getElementById(open.getAttribute('aria-controls')!);
		expect(target?.classList.contains('row-expansion')).toBe(true);
	});

	it('раскрытая строка помечена классом row-open (без :has)', () => {
		const expansion = createRawSnippet(() => ({ render: () => '<span>внутри</span>' }));
		const { container } = mount(
			[row({ expand: { open: true, ontoggle: vi.fn() } }), row({ key: 'b', name: 'B', expand: { open: false, ontoggle: vi.fn() } })],
			{ expansion },
		);
		expect(container.querySelectorAll('tr.row-open').length).toBe(1);
	});

	it('состояние: без своей подсказки title = подпись (на телефоне она обрезается)', () => {
		const { container } = mount([row()]);
		expect(container.querySelector('td.col-state')?.getAttribute('title')).toBe('Подключён');
	});

	describe('серверные таблицы', () => {
		beforeEach(() => vi.mocked(copyToClipboard).mockClear());

		it('nameLabel заменяет заголовок «Имя»', () => {
			mount([row()], { nameLabel: 'Сервер' });
			const heads = screen.getAllByRole('columnheader').map((h) => h.textContent?.trim());
			expect(heads).toContain('Сервер');
			expect(heads).not.toContain(m.tunnels_col_name());
		});

		it('без nameLabel заголовок прежний', () => {
			mount([row()]);
			expect(screen.getAllByRole('columnheader').map((h) => h.textContent?.trim())).toContain(m.tunnels_col_name());
		});

		it('activity: точка с текстом для чтения с экрана, не только цвет', () => {
			mount([row({ key: 'on', activity: 'online' }), row({ key: 'off', name: 'B', activity: 'offline' })]);
			expect(screen.getByRole('img', { name: m.tunnels_activity_online() })).toBeTruthy();
			expect(screen.getByRole('img', { name: m.tunnels_activity_offline() })).toBeTruthy();
		});

		it('без activity точки нет', () => {
			mount([row()]);
			expect(screen.queryByRole('img', { name: m.tunnels_activity_online() })).toBeNull();
			expect(screen.queryByRole('img', { name: m.tunnels_activity_offline() })).toBeNull();
		});

		it('copy: кнопка копирует значение через copyToClipboard', async () => {
			mount([row({ copy: '10.0.0.2' })]);
			await fireEvent.click(screen.getByRole('button', { name: new RegExp(m.common_copy()) }));
			expect(copyToClipboard).toHaveBeenCalledWith('10.0.0.2');
		});

		it('copy: успех и сбой показывают уведомление', async () => {
			const ok = vi.spyOn(notifications, 'success');
			const fail = vi.spyOn(notifications, 'error');
			mount([row({ copy: '10.0.0.2' })]);
			const btn = () => screen.getByRole('button', { name: new RegExp(m.common_copy()) });
			await fireEvent.click(btn());
			await vi.waitFor(() => expect(ok).toHaveBeenCalledWith(m.common_copied()));
			vi.mocked(copyToClipboard).mockResolvedValueOnce(false);
			await fireEvent.click(btn());
			await vi.waitFor(() => expect(fail).toHaveBeenCalledWith(m.tunnels_copy_failed()));
		});

		it('copy-кнопка со своим классом, не .eye', () => {
			mount([row({ copy: '10.0.0.2' })]);
			const btn = screen.getByRole('button', { name: new RegExp(m.common_copy()) });
			expect(btn.classList.contains('copy-btn')).toBe(true);
			expect(btn.classList.contains('eye')).toBe(false);
		});

		it('телефон: длинное имя сжимается, точка и кнопка копирования не сжимаются', () => {
			mount([row({ activity: 'online', copy: 'x', name: 'очень-длинное-имя-сервера.example.com', onopen: undefined })]);
			const phone = phoneBlock(rowSource);
			const namePhone = phoneBlock(nameSource);
			const nameTd = document.querySelector('td.col-name')!;
			expect(ruleFor(phone, ':global(tbody) tr .col-name', nameTd)).toMatch(/display:\s*flex/);
			expect(ruleFor(namePhone, '.name-text', document.querySelector('.name-text'))).toMatch(/min-width:\s*0/);
			expect(ruleFor(namePhone, '.activity', document.querySelector('.activity'))).toMatch(/flex:\s*none/);
			expect(ruleFor(namePhone, '.copy-btn', document.querySelector('.copy-btn'))).toMatch(/flex:\s*none/);
		});

		it('без copy кнопки копирования нет', () => {
			mount([row()]);
			expect(screen.queryByRole('button', { name: new RegExp(m.common_copy()) })).toBeNull();
		});

		it('строка без type и state рисуется, ячейки пустые', () => {
			const bare = { key: 'x', name: 'Bare' } as TunnelRowView;
			mount([bare]);
			expect(screen.getByText('Bare')).toBeTruthy();
			expect(document.querySelector('td.col-type')?.textContent?.trim()).toBe('');
			expect(document.querySelector('td.col-state')?.textContent?.trim()).toBe('');
		});

		it('phone:true колонка на телефоне отдельной строкой, остальные текстовые скрыты', () => {
			render(TunnelTable, {
				props: {
					columns: [
						...columns,
						{ id: 'text', key: 'ip', label: 'IP', phone: true },
						{ id: 'text', key: 'other', label: 'Прочее' },
					],
					rows: [row({ cells: { ip: '10.0.0.2', other: 'z' } })],
					ariaLabel: 'Серверы',
				},
			});
			const tr = document.querySelector('tbody tr')!;
			const [ipTd, otherTd] = Array.from(tr.querySelectorAll('td.col-text'));
			const grid = phoneGrid(gridSource, tr);
			expect(grid.hidden).toContain(otherTd);
			expect(grid.hidden).not.toContain(ipTd);
			const rule = ruleFor(phoneBlock(cellsSource), '.col-phone', ipTd);
			expect(rule).toMatch(/grid-column:\s*2\s*\/\s*4/);
			expect(rule).toMatch(/white-space:\s*nowrap/);
			expect(rule).toMatch(/text-overflow:\s*ellipsis/);
		});

		it('phone:true у колонки server: адрес виден на телефоне', () => {
			render(TunnelTable, {
				props: {
					columns: [...columns.filter((c) => c.id !== 'server'), { id: 'server', label: 'Сервер', phone: true }],
					rows: [row()],
					ariaLabel: 'Серверы',
				},
			});
			const tr = document.querySelector('tbody tr')!;
			const td = tr.querySelector('td.col-server')!;
			expect(phoneGrid(gridSource, tr).hidden).not.toContain(td);
			expect(ruleFor(phoneBlock(cellsSource), '.col-phone', td)).toMatch(/grid-column/);
		});

		it('phone:true у колонки node: узел виден на телефоне', () => {
			render(TunnelTable, {
				props: {
					columns: [...columns, { id: 'node', label: 'Узел', phone: true }],
					rows: [row({ node: 'ams-1' })],
					ariaLabel: 'Серверы',
				},
			});
			const tr = document.querySelector('tbody tr')!;
			const td = tr.querySelector('td.col-node')!;
			expect(phoneGrid(gridSource, tr).hidden).not.toContain(td);
			expect(ruleFor(phoneBlock(cellsSource), '.col-phone', td)).toMatch(/grid-column/);
		});

		it('без phone колонка скрыта, как раньше', () => {
			mount([row({ cells: { servers: '24' } })], { columns: [...columns, { id: 'text', key: 'servers', label: 'С' }] });
			const tr = document.querySelector('tbody tr')!;
			expect(phoneGrid(gridSource, tr).hidden).toContain(tr.querySelector('td.col-text'));
		});
	});
});
