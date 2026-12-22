import { describe, it, expect, afterEach, vi } from 'vitest';
import { get } from 'svelte/store';
import { render, fireEvent, screen, waitFor } from '@testing-library/svelte';
import LoginForm from './LoginForm.svelte';
import { locale } from '$lib/i18n';
import { api } from '$lib/api/client';
import { auth, isLoading } from '$lib/stores/auth';

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
	auth.clearError();
	vi.restoreAllMocks();
});

// Язык меняется в настройках, а они за авторизацией: англоязычный
// пользователь видел форму входа только по-русски. Переключатель на форме
// входа меняет язык сразу и запоминает выбор, как и в настройках.
describe('LoginForm: язык до входа', () => {
	it('переключает форму на английский и обратно', async () => {
		render(LoginForm);

		const en = screen.getByRole('button', { name: 'English' });
		expect(screen.getByRole('button', { name: 'Русский' }).getAttribute('aria-pressed')).toBe('true');
		expect(screen.getByRole('button', { name: 'Войти' })).toBeTruthy();

		await fireEvent.click(en);

		expect(locale.current).toBe('en');
		expect(localStorage.getItem('awg-manager-locale')).toBe('en');
		expect(screen.getByRole('button', { name: 'Sign in' })).toBeTruthy();
		expect(screen.getByLabelText('Username')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Русский' }));

		expect(locale.current).toBe('ru');
		expect(screen.getByRole('button', { name: 'Войти' })).toBeTruthy();
	});

	it('подписывает группу переключателя для экранного диктора', () => {
		render(LoginForm);
		expect(screen.getByRole('group', { name: 'Язык интерфейса' })).toBeTruthy();
	});
});

describe('LoginForm: ввод', () => {
	it('курсор сразу в логине', () => {
		render(LoginForm);
		expect(document.activeElement).toBe(screen.getByLabelText('Логин'));
	});

	it('неверный пароль: форма на месте, логин сохранён, курсор в пустом пароле', async () => {
		await auth.logout(); // снимает начальный loading
		let refuse!: (e: Error) => void;
		vi.spyOn(api, 'login').mockReturnValue(new Promise<never>((_, reject) => (refuse = reject)));
		render(LoginForm);
		const login = screen.getByLabelText<HTMLInputElement>('Логин');
		const password = screen.getByLabelText<HTMLInputElement>('Пароль');
		await fireEvent.input(login, { target: { value: 'admin' } });
		await fireEvent.input(password, { target: { value: 'wrong' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Войти' }));
		// Ответа ещё нет. isLoading прячет форму целиком (+layout) — во время входа он молчит.
		expect(api.login).toHaveBeenCalledOnce();
		expect(get(isLoading)).toBe(false);
		expect(login.value).toBe('admin');
		refuse(new Error('Неверный логин или пароль'));
		expect((await screen.findByRole('alert')).textContent).toContain('Неверный логин или пароль');
		await waitFor(() => expect(document.activeElement).toBe(password));
		expect(login.value).toBe('admin');
		expect(password.value).toBe('');
	});

	it('панель не ответила: говорит об этом, а не «Failed to fetch»', async () => {
		vi.spyOn(api, 'login').mockRejectedValue(new TypeError('Failed to fetch'));
		render(LoginForm);
		await fireEvent.input(screen.getByLabelText('Логин'), { target: { value: 'admin' } });
		await fireEvent.input(screen.getByLabelText('Пароль'), { target: { value: 'x' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Войти' }));
		expect((await screen.findByRole('alert')).textContent?.trim()).toBe('Панель не отвечает');
	});
});
