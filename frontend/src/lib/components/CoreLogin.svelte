<script lang="ts">
	// Вход в ядро 3.0 вокруг страниц модуля: не вошёл — форма вместо страницы, адрес прежний (B15).
	import { onMount, tick, type Snippet } from 'svelte';
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { Button, Card, Input, SegmentedControl } from '$lib/components/ui';
	import type { SegmentedOption } from '$lib/components/ui/segmentedControl';
	import BrandLogoMark from '$lib/components/layout/BrandLogoMark.svelte';
	import LoadingSpinner from '$lib/components/layout/LoadingSpinner.svelte';
	import { coreAuth, coreLoginShown, type AuthMethod } from '$lib/stores/coreAuth';
	import { createPersistedStore } from '$lib/stores/persisted';
	import { failure } from '$lib/utils/failure';

	let { children }: { children: Snippet } = $props();

	let login = $state('');
	let password = $state('');
	let error = $state('');
	let submitting = $state(false);
	let form: HTMLFormElement | undefined = $state();

	// Тот же выбор, что у формы 2.x: способ входа помнит браузер.
	const preferred = createPersistedStore<AuthMethod>('awgm-login-method', {
		defaultValue: 'router',
		deserialize: (raw) => (raw === 'entware' ? 'entware' : 'router'),
		serialize: (value) => value,
	});
	const methods = $derived($coreAuth.methods);
	const method = $derived(methods.length === 1 ? methods[0] : $preferred);
	const isEntware = $derived(method === 'entware');
	const methodOptions: SegmentedOption<AuthMethod>[] = $derived([
		{ value: 'router', label: m.login_method_router() },
		{ value: 'entware', label: 'Entware' },
	]);

	// До ответа ядра меню остаётся: у вошедшего оно мигало бы на каждой странице модуля.
	const formShown = $derived($coreAuth.checked && !$coreAuth.authenticated);
	$effect(() => {
		if (!formShown) return;
		coreLoginShown.set(true);
		return () => coreLoginShown.set(false);
	});

	onMount(() => {
		coreAuth.check().catch((e: unknown) => (error = errorText(e)));
	});

	function errorText(e: unknown): string {
		if (e instanceof ApiError) {
			if (e.code === 'auth_failed') return m.core_login_auth_failed();
			if (e.code === 'weak_password') return m.core_login_weak_password();
			if (e.code === 'entware_unavailable') return m.core_login_entware_unavailable();
			const seconds = e.details?.retryAfter;
			if (e.code === 'too_many_attempts' && typeof seconds === 'number') return m.core_login_too_many_attempts({ seconds });
		}
		// Остальное, в том числе router_unavailable, — словами ядра: причину знает оно.
		const { reason } = failure(e);
		return reason[0].toUpperCase() + reason.slice(1);
	}

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		if (!login || !password || submitting) return;
		submitting = true;
		error = '';
		try {
			await coreAuth.login(login, password, method);
		} catch (err) {
			error = errorText(err);
		}
		password = '';
		submitting = false;
		// Отказ: логин остаётся, курсор — в пустом пароле (поле до tick отключено).
		await tick();
		if (form) focusEmpty(form);
	}

	/** Курсор — в первое пустое поле: после конца сессии логин уже заполнен. */
	function focusEmpty(form: HTMLFormElement) {
		[...form.querySelectorAll('input')].find((input) => !input.value)?.focus();
	}

	function clearError() {
		error = '';
	}
</script>

{#if $coreAuth.authenticated}
	{@render children()}
{:else}
	<div class="core-login">
		{#if formShown}
			<div class="core-login-card">
				<Card padding="lg">
					<div class="header">
						<BrandLogoMark dimension={52} />
						<h1>AWG Manager</h1>
						<p class="subtitle">{isEntware ? m.login_subtitle_entware() : m.login_subtitle_router()}</p>
					</div>

					<form onsubmit={submit} bind:this={form} use:focusEmpty>
						{#if $coreAuth.lost === 'session_expired'}
							<p class="notice" role="status">{m.api_session_expired()}</p>
						{/if}
						{#if error}
							<p class="notice notice-error" role="alert">{error}</p>
						{/if}
						{#if methods.length > 1}
							<SegmentedControl
								value={method}
								options={methodOptions}
								ariaLabel={m.login_method_aria()}
								disabled={submitting}
								fullWidth
								onchange={(value) => {
									preferred.set(value);
									clearError();
								}}
							/>
						{/if}
						<Input
							label={m.login_label_login()}
							placeholder={isEntware ? m.login_placeholder_login_entware() : m.login_placeholder_login_router()}
							name="login"
							autocomplete="username"
							disabled={submitting}
							bind:value={login}
							oninput={clearError}
							fullWidth
						/>
						<Input
							type="password"
							label={m.login_label_password()}
							placeholder={isEntware ? m.login_placeholder_password_entware() : m.login_placeholder_password_router()}
							name="password"
							autocomplete="current-password"
							disabled={submitting}
							bind:value={password}
							oninput={clearError}
							fullWidth
						/>
						<Button type="submit" variant="primary" size="md" fullWidth loading={submitting} disabled={!login || !password}>
							{submitting ? m.login_submitting() : m.login_submit()}
						</Button>
					</form>
				</Card>
			</div>
		{:else}
			<LoadingSpinner />
		{/if}
	</div>
{/if}

<style>
	.core-login {
		min-height: calc(100dvh - var(--app-header-height));
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 1rem;
	}

	.core-login-card {
		width: 100%;
		max-width: 380px;
	}

	/* Отступ — здесь: сброс margin из app.css сильнее утилит Tailwind. */
	.header {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 0.5rem;
		margin-bottom: 1.5rem;
		text-align: center;
	}

	h1 {
		font-size: 1.5rem;
	}

	form {
		display: flex;
		flex-direction: column;
		gap: 1rem;
	}

	.subtitle {
		color: var(--color-text-secondary);
		font-size: 0.875rem;
	}

	.notice {
		--notice-color: var(--color-warning);
		padding: 0.75rem;
		border: 1px solid var(--notice-color);
		border-radius: var(--radius-sm);
		background: color-mix(in srgb, var(--notice-color) 15%, transparent);
		font-size: 0.875rem;
		text-align: center;
	}

	.notice-error {
		--notice-color: var(--color-error);
		color: var(--color-error);
	}
</style>
