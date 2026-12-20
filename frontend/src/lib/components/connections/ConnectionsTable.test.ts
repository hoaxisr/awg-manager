import { describe, it, expect, vi } from 'vitest';
import { render, fireEvent } from '@testing-library/svelte';
import ConnectionsTable from './ConnectionsTable.svelte';
import { m } from '$lib/i18n';
import type { ConntrackConnection } from '$lib/types';

const conn: ConntrackConnection = {
	protocol: 'tcp',
	src: '192.168.1.10',
	dst: '1.1.1.1',
	srcPort: 50000,
	dstPort: 443,
	state: 'ESTABLISHED',
	packets: 1,
	bytes: 100,
	bytesIn: 50,
	bytesOut: 50,
	ttl: 100,
	routeClass: 'direct',
	interface: 'eth0',
	tunnelId: '',
	tunnelName: '',
	clientMac: '',
	clientName: ''
};

// Enter/пробел на «убить соединение» — нажатие кнопки, а не выбор строки:
// обработчик строки не должен перехватывать их клавиши.
describe('ConnectionsTable: клавиатура на кнопке «убить соединение»', () => {
	function setup() {
		const onSelect = vi.fn();
		const { container } = render(ConnectionsTable, {
			props: {
				connections: [conn],
				group: 'none',
				pagination: { total: 1, offset: 0, limit: 50, returned: 1 },
				selectedKey: null,
				sortBy: '',
				sortDir: 'desc',
				onSortChange: () => {},
				onPageChange: () => {},
				onSelect,
				onKill: () => {}
			}
		});
		const row = container.querySelector('.row') as HTMLElement;
		const kill = row.querySelector('.kill-btn') as HTMLButtonElement;
		return { onSelect, row, kill };
	}

	it('Enter на кнопке не выбирает строку и не гасит нажатие кнопки', async () => {
		const { onSelect, kill } = setup();
		expect(await fireEvent.keyDown(kill, { key: 'Enter' })).toBe(true);
		expect(onSelect).not.toHaveBeenCalled();
	});

	it('Отдельная кнопка открывает строку', async () => {
		const { onSelect, row } = setup();
		const open=row.querySelector('button.open-flow')!;expect(open.contains(row.querySelector('.kill-btn'))).toBe(false);await fireEvent.click(open);
		expect(onSelect).toHaveBeenCalledOnce();
	});
});

describe('ConnectionsTable: группа AWGM Route', () => {
	it('показывает группу соединения, когда она известна', () => {
		const props = {
			group: 'none' as const,
			pagination: { total: 1, offset: 0, limit: 50, returned: 1 },
			selectedKey: null,
			sortBy: '' as const,
			sortDir: 'desc' as const,
			onSortChange: () => {},
			onPageChange: () => {},
			onSelect: () => {},
			onKill: () => {}
		};
		const { container, unmount } = render(ConnectionsTable, { props: { ...props, connections: [{ ...conn, fircGroup: 'YouTube' }] } });
		expect(container.textContent).toContain('YouTube');
		unmount();
		const plain = render(ConnectionsTable, { props: { ...props, connections: [conn] } });
		expect(plain.container.textContent).not.toContain('YouTube');
	});
});

describe('ConnectionsTable: явный прокси', () => {
	function setup(c: Partial<ConntrackConnection>) {
		return render(ConnectionsTable, {
			props: {
				connections: [{ ...conn, ...c }],
				group: 'none',
				pagination: { total: 1, offset: 0, limit: 50, returned: 1 },
				selectedKey: null,
				sortBy: '',
				sortDir: 'desc',
				onSortChange: () => {},
				onPageChange: () => {},
				onSelect: () => {},
				onKill: () => {}
			}
		});
	}

	it('согласует aria-label с целью и отдельным локальным входом', () => {
		const { container, unmount } = setup({
			mode: 'socks',
			dst: '127.0.0.1',
			dstPort: 1080,
			domain: 'example.org'
		});
		const row = container.querySelector('.row')!;
		const label = row.querySelector('button.open-flow')!.getAttribute('aria-label')!;
		const dst = row.querySelector('.dst')!.textContent!;
		expect(dst).toContain('example.org');
		expect(dst).toContain(m.cx_listener() + ' · 127.0.0.1:1080');
		expect(label).toContain('example.org');
		expect(label).toContain(m.cx_listener() + ' · 127.0.0.1:1080');
		expect(label).not.toContain('→ 127.0.0.1:1080');
		unmount();
	});

	it('показывает ce_un для прокси без цели', () => {
		const { container, unmount } = setup({
			mode: 'mixed',
			dst: '127.0.0.1',
			dstPort: 7890
		});
		const row = container.querySelector('.row')!;
		expect(row.querySelector('.dst')!.textContent).toContain(m.ce_un());
		expect(row.querySelector('button.open-flow')!.getAttribute('aria-label')).toContain(m.ce_un());
		unmount();
	});
});

describe('ConnectionsTable: TProxy TCP Redirect и безопасный сброс', () => {
	function setup(c: Partial<ConntrackConnection>) {
		return render(ConnectionsTable, {
			props: {
				connections: [{ ...conn, ...c }],
				group: 'none',
				pagination: { total: 1, offset: 0, limit: 50, returned: 1 },
				selectedKey: null,
				sortBy: '',
				sortDir: 'desc',
				onSortChange: () => {},
				onPageChange: () => {},
				onSelect: () => {},
				onKill: () => {}
			}
		});
	}

	it('отображает Sing-box · direct для TProxy TCP Redirect и никогда не показывает Локально', () => {
		const { container, unmount } = setup({
			engine: 'singbox',
			mode: 'redirect',
			routeClass: 'singbox',
			tunnelName: '',
			outbound: 'direct',
			exitKey: 'sb:0123456789abcdef01234567'
		});
		const row = container.querySelector('.row')!;
		expect(row.textContent).toContain('Sing-box · direct');
		expect(row.textContent).not.toContain(m.diag_conn_filter_local());
		unmount();
	});

	it('скрывает .kill-btn при flowId без generation и показывает при наличии generation', () => {
		const noGen = setup({ flowId: 'f1', generation: '' });
		expect(noGen.container.querySelector('.kill-btn')).toBeNull();
		noGen.unmount();

		const withGen = setup({ flowId: 'f1', generation: '0:11' });
		expect(withGen.container.querySelector('.kill-btn')).toBeTruthy();
		withGen.unmount();
	});
});
