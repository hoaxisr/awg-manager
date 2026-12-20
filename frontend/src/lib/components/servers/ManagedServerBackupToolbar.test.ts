// Кнопки резервной копии в шапке страницы WireGuard. На телефоне они остаются
// рядом с «Добавить сервер» в правой строке шапки (PageHeader .actions
// переносит и прижимает вправо) своей естественной ширины: прежний
// телефонный блок растягивал панель на всю строку и «Импорт» — на полстроки.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render } from '@testing-library/svelte';
import { ruleFor } from '$lib/test-utils/cssRules';

vi.mock('$lib/api/client', () => ({ api: {} }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), error: vi.fn() } }));

import ManagedServerBackupToolbar from './ManagedServerBackupToolbar.svelte';
import source from './ManagedServerBackupToolbar.svelte?raw';

afterEach(() => cleanup());

describe('ManagedServerBackupToolbar: телефон', () => {
	it('панель — строка кнопок естественной ширины, без растягивания на телефоне', () => {
		const { container } = render(ManagedServerBackupToolbar, { props: { showExport: false } });
		const bar = container.querySelector('.backup-toolbar');
		expect(ruleFor(source, '.backup-toolbar', bar)).toMatch(/display:\s*flex/);
		const style = source.slice(source.indexOf('<style>'));
		expect(style).not.toMatch(/\.backup-toolbar[^{]*\{[^}]*(width:\s*100%|flex:\s*1 0 100%|display:\s*grid)/);
	});
});
