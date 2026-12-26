import { describe, it, expect, afterEach, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { createRawSnippet, flushSync } from 'svelte';
import Login from '$lib/components/layout/Login.svelte';
import { coreAuth } from '$lib/stores/coreAuth';
import ConfirmModal from '$lib/components/ui/ConfirmModal.svelte';
import { locale } from './index';

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

describe('переведённые компоненты перерисовываются при смене языка', () => {
	it('Login', async () => {
		vi.stubGlobal('fetch', async () => new Response('{"authenticated":false,"methods":["router","entware"]}'));
		await coreAuth.check();
		render(Login, { children: createRawSnippet(() => ({ render: () => '<p></p>' })) });
		expect(screen.getByRole('button', { name: 'Войти' })).toBeTruthy();
		expect(screen.getByLabelText('Логин')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Роутер' })).toBeTruthy();

		locale.set('en');
		flushSync();

		expect(screen.getByRole('button', { name: 'Sign in' })).toBeTruthy();
		expect(screen.getByLabelText('Username')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Router' })).toBeTruthy();
		vi.unstubAllGlobals();
	});

	it('ConfirmModal: дефолтные подписи следуют языку, переданные — нет', () => {
		const props = { open: true, title: 'T', message: 'M', onConfirm: () => {}, onClose: () => {} };
		render(ConfirmModal, { props });
		render(ConfirmModal, { props: { ...props, confirmLabel: 'Сбросить' } });
		expect(screen.getAllByRole('button', { name: 'Отмена' })).toHaveLength(2);
		expect(screen.getByRole('button', { name: 'Удалить' })).toBeTruthy();

		locale.set('en');
		flushSync();

		expect(screen.getAllByRole('button', { name: 'Cancel' })).toHaveLength(2);
		expect(screen.getByRole('button', { name: 'Delete' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Сбросить' })).toBeTruthy();
	});
});
