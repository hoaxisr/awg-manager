import { expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import type { SystemFileEntry } from '$lib/api/client';
import FileTable from './FileTable.svelte';

it('размер файла — «МБ», как в остальной панели', () => {
	const file = { name: 'a.bin', path: '/opt/a.bin', isDir: false, size: 1.5 * 1024 * 1024, mode: '-rw-r--r--', modTime: '' } as unknown as SystemFileEntry;
	const noop = vi.fn();
	render(FileTable, {
		props: {
			entries: [file], loading: false, readOnly: false, selectedPath: null, checked: new Set<string>(), scriptStatuses: {}, runningActionPath: null,
			onSelect: noop, onOpen: noop, onToggleCheck: noop, onContextMenu: noop, onScriptAction: noop, onProps: noop, onEdit: noop, onDelete: noop,
		},
	});
	expect(screen.getByText('1,5 МБ')).toBeTruthy();
});
