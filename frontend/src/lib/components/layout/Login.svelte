<script lang="ts">
	// Вход в ядро вокруг содержимого оболочки: не вошёл — форма на его месте, адрес прежний (B15).
	import { onMount, tick, type Snippet } from 'svelte';
	import { ApiError } from '$lib/api/core';
	import { m, locale, LOCALES, LOCALE_LABELS, type Locale } from '$lib/i18n';
	import { Button, Card, Input, SegmentedControl } from '$lib/components/ui';
	import type { SegmentedOption } from '$lib/components/ui/segmentedControl';
	import BrandLogoMark from './BrandLogoMark.svelte';
	import LoadingSpinner from './LoadingSpinner.svelte';
	import { coreAuth, type AuthMethod } from '$lib/stores/coreAuth';
	import { createPersistedStore } from '$lib/stores/persisted';
	import { failure } from '$lib/utils/failure';

	interface Props {
		/** Эта страница открыта и без входа (соглашение). */
		open?: boolean;
		children: Snippet;
	}
	let { open = false, children }: Props = $props();

	let login = $state('');
	let password = $state('');
	/** Отказ целиком, а не текст: текст меняется вместе с языком. */
	let error = $state.raw<unknown>(null);
	let submitting = $state(false);
	let asking = $state(false);
	let form: HTMLFormElement | undefined = $state();

	// Способ входа помнит браузер.
	const preferred = createPersistedStore<AuthMethod>('awgm-login-method', {
		defaultValue: 'router',
		deserialize: (raw) => (raw === 'entware' ? 'entware' : 'router'),
		serialize: (value) => value,
	});
	const methods = $derived($coreAuth.methods);
	const method = $derived(methods.length === 1 ? methods[0] : $preferred);
	const expired = $derived($coreAuth.lost === 'session_expired');
	const isEntware = $derived(method === 'entware');
	const methodOptions: SegmentedOption<AuthMethod>[] = $derived([
		{ value: 'router', label: m.login_method_router() },
		{ value: 'entware', label: 'Entware' },
	]);

	const languageOptions: SegmentedOption<Locale>[] = LOCALES.map((value) => ({ value, label: LOCALE_LABELS[value] }));

	onMount(ask);

	async function ask() {
		asking = true;
		try {
			await coreAuth.check();
			error = null;
		} catch (e) {
			// У вошедшего страница на месте: ошибка всплыла бы потом, рядом с концом сессии.
			if (!$coreAuth.authenticated) error = e;
		}
		asking = false;
	}

	/** Коды, которые отдают вход и проверка входа; через дробь — причина из `details.reason`. */
	const texts: Record<string, () => string> = {
		auth_failed: m.core_login_auth_failed,
		weak_password: m.core_login_weak_password,
		router_unavailable: m.core_login_router_unavailable,
		'router_unavailable/lockout_policy': m.core_login_router_lockout_policy,
		entware_unavailable: m.core_login_entware_unavailable,
		unavailable: m.core_login_unavailable,
		forbidden: m.core_login_forbidden,
		'forbidden/host': m.core_login_forbidden_host,
		'forbidden/cross_site': m.core_login_forbidden_cross_site,
		'forbidden/no_origin': m.core_login_forbidden_no_origin,
		invalid_body: m.core_login_invalid_body,
		bad_response: m.core_login_bad_response,
	};

	function errorText(e: unknown): string {
		if (e instanceof ApiError) {
			const seconds = e.details?.retryAfter;
			if (e.code === 'too_many_attempts' && typeof seconds === 'number') return m.core_login_too_many_attempts({ seconds });
			return (texts[`${e.code}/${e.details?.reason}`] ?? texts[e.code])?.() ?? e.message;
		}
		const { reason } = failure(e);
		return reason[0].toUpperCase() + reason.slice(1);
	}

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		if (!login || !password || submitting) return;
		submitting = true;
		error = null;
		try {
			await coreAuth.login(login, password, method);
		} catch (err) {
			error = err;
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
		error = null;
	}
</script>

{#if open || $coreAuth.authenticated}
	{@render children()}
{:else}
	<div class="core-login">
		{#if $coreAuth.checked}
			<div class="core-login-card">
				<Card padding="lg">
					<div class="language">
						<SegmentedControl
							value={locale.current}
							options={languageOptions}
							ariaLabel={m.settings_language_label()}
							onchange={(next) => locale.set(next)}
						/>
					</div>

					<div class="header">
						<BrandLogoMark dimension={52} />
						<h1>AWG Manager</h1>
						{#if methods.length > 0}
							<p class="subtitle">{isEntware ? m.login_subtitle_entware() : m.login_subtitle_router()}</p>
						{/if}
					</div>

					{#if methods.length === 0}
						<!-- Способов ядро не назвало: пароль ушёл бы не туда, а сессия, может быть, жива. -->
						<div class="stack">
							{#if error}
								<p class="notice notice-error" role="alert">{errorText(error)}</p>
							{/if}
							<Button variant="primary" size="md" fullWidth loading={asking} onclick={ask}>{m.common_retry()}</Button>
						</div>
					{:else}
						<form class="stack" onsubmit={submit} bind:this={form} use:focusEmpty>
							{#if expired}
								<p class="notice" id="core-login-expired">{m.api_session_expired()}</p>
							{/if}
							{#if error}
								<p class="notice notice-error" role="alert">{errorText(error)}</p>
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
								describedBy={expired ? 'core-login-expired' : undefined}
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
								describedBy={expired ? 'core-login-expired' : undefined}
								disabled={submitting}
								bind:value={password}
								oninput={clearError}
								fullWidth
							/>
							<Button type="submit" variant="primary" size="md" fullWidth loading={submitting} disabled={!login || !password}>
								{submitting ? m.login_submitting() : m.login_submit()}
							</Button>
						</form>
						<p class="hint">{isEntware ? m.login_hint_entware() : m.login_hint_router()}</p>
					{/if}
					<p class="hint terms">{m.login_terms_prefix()} <a href="/terms">{m.login_terms_link()}</a></p>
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

	.language {
		display: flex;
		justify-content: flex-end;
		margin: -1.25rem -1.25rem 0.5rem 0;
	}

	/* На узком экране переключатель во всю ширину: сдвиг вправо вывел бы его за край полей. */
	@media (max-width: 640px) {
		.language {
			margin-right: 0;
		}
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

	.stack {
		display: flex;
		flex-direction: column;
		gap: 1rem;
	}

	.subtitle {
		color: var(--color-text-secondary);
		font-size: 0.875rem;
	}

	.hint {
		margin-top: 1.5rem;
		text-align: center;
		font-size: 0.75rem;
		color: var(--color-text-muted);
	}

	.hint.terms {
		margin-top: 0.2rem;
	}

	.hint a {
		/* Не `--color-accent`: на белой карточке он бледнее текста рядом. */
		color: var(--color-accent-hover);
		text-decoration: underline;
		text-underline-offset: 2px;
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
