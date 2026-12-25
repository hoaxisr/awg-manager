<script lang="ts">
	// Выключатель, состояние маршрутизации и всё, что о ней стоит знать до правил.
	import { m } from '$lib/i18n';
	import { Badge, Button, Toggle } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import { ApiError } from '$lib/api/core';
	import type { ShoesState } from './api';
	import { errorText, holderName, lastErrorView, routesErrorText } from './errors';
	import type { Draft } from './model';
	import Notice from './Notice.svelte';
	import { mode, warnings } from './view';

	interface Props {
		state: ShoesState;
		draft: Draft | null;
		/** В сохранённых настройках нет правил: советовать DNS было незачем. */
		noRules?: boolean;
		/** Название списка по тегу. */
		titleOf: (tag: string) => string;
		tunnelName: (id: string) => string;
		busy: boolean;
		/** Отказ последнего нажатия: `on` — включали. */
		error: { on: boolean; error: unknown } | null;
		ontoggle: (on: boolean) => void;
		/** Открыть настройки списка; без него кнопки нет. */
		onopenlist?: (tag: string, focus: 'via') => void;
	}

	let { state: s, draft, noRules = false, titleOf, tunnelName, busy, error, ontoggle, onopenlist }: Props = $props();

	/** Столько адресов называем сами, остальные — числом. */
	const SHOWN = 10;
	/** Адрес у модуля один (BEHAVIOR.md, B52), но у выключенной маршрутизации состояние его не называет. */
	const CLIENT_DNS = '172.18.0.2';

	const view = $derived(mode(s));
	const held = $derived(s.right.held);
	/** Чужой держатель — другой движок ядра или служба вне его; вторая здесь одна — FIRC. */
	const holder = $derived(holderName(s.right.lock ?? s.right.holder ?? ''));
	const firc = $derived(s.right.lock !== null || s.right.holder === 'firc');
	// Выключить можно всегда: без движка адреса из правил остаются закрыты.
	const locked = $derived(busy || (!held && (view === 'noEngine' || view === 'busy')));

	const refusal = $derived.by(() => {
		if (!error) return null;
		const e = error.error;
		// То же самое говорит плашка «маршрутами управляет …».
		if (view === 'busy' && e instanceof ApiError && e.code === 'conflict') return null;
		const text = errorText(e, error.on ? 'enable' : 'disable');
		return text && { text, code: e instanceof ApiError ? e.code : '', details: e instanceof Error ? e.message : '' };
	});
	const last = $derived.by(() => {
		const code = s.lastError?.code;
		if (view === 'busy' && code === 'shoes.lock_held') return null;
		if (view === 'noEngine' && code === 'shoes.not_ready') return null;
		if (refusal && refusal.code === code) return null;
		return lastErrorView(s, titleOf, tunnelName);
	});
	const failure = $derived(view === 'failed' && !last && !refusal ? { text: m.m_shoes_state_not_started(), details: '' } : last);

	// Запускается — повторять нечего; занято или без движка — включение только откажет.
	const canRetry = $derived(view === 'failed' || view === 'on');
	const canOpenList = $derived(last?.openList !== undefined && onopenlist !== undefined);

	const warned = $derived(draft && warnings(s, draft));
	const unroutedRules = $derived(warned ? [...warned.unroutedByRow.keys()].sort((a, b) => a - b).map((row) => row + 1) : []);

	async function copy(text: string) {
		if (await copyToClipboard(text)) notifications.success(m.common_copied());
		else notifications.error(m.diag_about_copy_failed());
	}
</script>

{#snippet openFirc()}
	<Button size="md" href="/routing?tab=firc">{m.m_shoes_busy_open()}</Button>
{/snippet}

{#snippet repair()}
	{#if canOpenList}
		<Button size="md" onclick={() => last?.openList && onopenlist?.(last.openList, 'via')}>{m.m_shoes_open_list()}</Button>
	{/if}
	{#if canRetry}
		<Button size="md" loading={busy} onclick={() => ontoggle(true)}>
			{view === 'on' ? m.common_retry() : m.m_shoes_start_again()}
		</Button>
	{/if}
{/snippet}

<div class="top" role="status">
	<Toggle
		size="sm"
		spinner="overlay"
		controlled
		checked={held}
		loading={busy}
		disabled={locked}
		ariaLabel={m.nav_item_engine()}
		onchange={ontoggle}
	/>
	<b>{held ? m.m_shoes_state_on() : m.m_shoes_state_off()}</b>
	{#if held}
		{#if view === 'on'}
			<Badge state="ok">{m.m_shoes_state_working()}</Badge>
		{:else if view === 'starting'}
			<Badge state="off">{m.m_shoes_state_starting()}</Badge>
		{:else}
			<Badge state="err">{m.m_shoes_state_broken()}</Badge>
		{/if}
	{/if}
</div>

{#if view === 'busy'}
	<Notice tone="warn" text={m.m_shoes_busy_text({ name: holder })} actions={firc ? openFirc : undefined}>
		{m.m_shoes_busy_title({ name: holder })}
	</Notice>
{:else if view === 'noEngine'}
	{@const absent = s.engine.status === 'absent'}
	<Notice
		tone={held ? 'error' : 'warn'}
		text={absent ? m.m_shoes_engine_reinstall() : m.m_shoes_engine_update()}
		details={s.engine.reason}
	>
		{absent ? m.m_shoes_engine_absent() : m.m_shoes_engine_unsupported()}
	</Notice>
{/if}

{#if refusal}
	<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>
{/if}

{#if failure}
	<Notice
		tone={view === 'failed' ? 'error' : 'warn'}
		text={last?.advice}
		details={failure.details}
		actions={canOpenList || canRetry ? repair : undefined}
	>
		{failure.text}
	</Notice>
{/if}

{#if s.right.error && view !== 'busy'}
	<Notice tone="warn" details={s.right.error}>{m.m_shoes_error_right()}</Notice>
{/if}

<!-- И без права: уборка могла сорваться, а закрытые адреса остались на роутере. -->
{#if !s.ready && s.blocked.length > 0}
	{@const more = s.blocked.length - SHOWN}
	<Notice
		tone="warn"
		text={s.blocked.slice(0, SHOWN).join(', ') + (more > 0 ? ` ${m.m_shoes_and_more({ count: more })}` : '')}
	>
		{m.m_shoes_blocked({ count: s.blocked.length })}
	</Notice>
{/if}

{#if s.routesError}
	<Notice tone="warn" details={s.routesError.message}>{routesErrorText(s.routesError)}</Notice>
{/if}

{#each s.listsOverLimit as over (over.tag)}
	<Notice tone="warn" text={m.m_shoes_over_limit_text()}>
		{m.m_shoes_over_limit({ title: titleOf(over.tag), routes: over.routes, limit: s.listRouteLimit })}
	</Notice>
{/each}

{#if unroutedRules.length > 0}
	<Notice tone="warn">{m.m_shoes_unrouted_rules({ count: unroutedRules.length, rules: unroutedRules.join(', ') })}</Notice>
{/if}

<!-- Движок не отвечает — и DNS по этому адресу не отвечает: советовать его нельзя, а прописанный пора убрать.
     Занято другим движком — молчим: по тому же адресу может отвечать он. -->
{#if held && s.clientDns && (view === 'on' || view === 'starting')}
	{@const dns = s.clientDns}
	<Notice text={m.m_shoes_dns_text()}>
		{m.m_shoes_dns_title()} <b>{dns}</b>
		<button type="button" class="kv-link" onclick={() => copy(dns)}>{m.m_shoes_dns_copy()}</button>
	</Notice>
{:else if view !== 'on' && view !== 'starting' && view !== 'busy' && !noRules}
	<p class="line kv-muted">{m.m_shoes_dns_remove({ dns: s.clientDns ?? CLIENT_DNS })}</p>
{/if}

<!-- С отказом запись стоит до следующего повода. -->
{#if s.pendingRoutes > 0 && !s.routesError}
	<p class="line kv-muted" role="status">{m.m_shoes_pending_routes({ count: s.pendingRoutes })}</p>
{/if}

<style>
	.top {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 12px;
		font-size: 16px;
	}

	b {
		font-weight: 500;
	}

	.line {
		margin: 10px 0 0;
	}
</style>
