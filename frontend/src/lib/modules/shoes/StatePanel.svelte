<script lang="ts">
	// Выключатель, состояние маршрутизации и всё, что о ней стоит знать до правил.
	import { m } from '$lib/i18n';
	import { Copy } from 'lucide-svelte';
	import { Button, IconButton } from '$lib/components/ui';
	import { copyNotify } from '$lib/utils/copyNotify';
	import { ApiError } from '$lib/api/core';
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import type { ShoesState } from './api';
	import { errorText, holderName, lastErrorView, routesErrorText } from './errors';
	import type { Draft } from './model';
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
		/** Прочитать состояние заново: об остановке FIRC с консоли панель сама не узнаёт. */
		onrecheck: () => void;
		/** Открыть настройки списка; без него кнопки нет. */
		onopenlist?: (tag: string, focus: 'via') => void;
	}

	let { state: s, draft, noRules = false, titleOf, tunnelName, busy, error, ontoggle, onrecheck, onopenlist }: Props = $props();

	const id = $props.id();
	/** Показано, где в роутере указать DNS. */
	let where = $state(false);

	/** Столько адресов называем сами, остальные — числом. */
	const SHOWN = 10;

	const view = $derived(mode(s));
	const held = $derived(s.right.held);
	/** Чужой держатель — другой движок ядра или служба вне его; вторая здесь одна — FIRC. */
	const holder = $derived(holderName(s.right.lock ?? s.right.holder ?? ''));
	const outside = $derived(s.right.lock !== null);
	/** Файл — первым: пока его нет, скрипт FIRC может запустить движок снова, и он вернётся с перезапуском роутера. */
	const STOP_FIRC = 'touch /opt/etc/firc/disabled && /opt/etc/init.d/S99firc stop';
	// Выключить можно всегда: без движка адреса из правил остаются закрыты.
	const locked = $derived(busy || (!held && (view === 'noEngine' || view === 'busy')));

	const badge = $derived.by(() => {
		if (!held) return undefined;
		if (view === 'on') return { state: 'ok', text: m.m_shoes_state_working() } as const;
		if (view === 'starting') return { state: 'off', text: m.m_shoes_state_starting() } as const;
		return { state: 'err', text: m.m_shoes_state_broken() } as const;
	});

	const refusal = $derived.by(() => {
		if (!error) return null;
		const e = error.error;
		const text = errorText(e, error.on ? 'enable' : 'disable');
		return text && { text, code: e instanceof ApiError ? e.code : '', details: e instanceof Error ? e.message : '' };
	});
	const last = $derived.by(() => {
		const code = s.lastError?.code;
		if (view === 'noEngine' && code === 'shoes.not_ready') return null;
		if (refusal && refusal.code === code) return null;
		return lastErrorView(s, titleOf, tunnelName);
	});
	// Движок не отвечает — и DNS по этому адресу не отвечает: советовать его нельзя, а прописанный пора убрать.
	// Не запустился — его сейчас чинят и запустят снова: убирать рано. Занято другим движком — молчим: по тому же
	// адресу может отвечать он.
	const answers = $derived(view === 'on' || view === 'starting');
	const failure = $derived(view === 'failed' && !last && !refusal ? { text: m.m_shoes_state_not_started(), details: '' } : last);

	// Запускается — повторять нечего; занято или без движка — включение только откажет.
	const canRetry = $derived(view === 'failed' || view === 'on');
	const canOpenList = $derived(last?.openList !== undefined && onopenlist !== undefined);

	const warned = $derived(draft && warnings(s, draft));
	const unroutedRules = $derived(warned ? [...warned.unroutedByRow.keys()].sort((a, b) => a - b).map((row) => row + 1) : []);
</script>

{#snippet recheck()}
	<Button size="md" onclick={onrecheck}>{m.common_check()}</Button>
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

<EngineBar
	on={held}
	title={held ? m.m_shoes_state_on() : m.m_shoes_state_off()}
	label={m.nav_item_engine()}
	{badge}
	{busy}
	{locked}
	{ontoggle}
>
	{#if answers}
		<div class="dns">
			<span>{m.m_shoes_dns_for_router()} <b>{s.clientDns}</b></span>
			<IconButton size="md" ariaLabel={m.m_shoes_dns_copy()} title={m.m_shoes_dns_copy()} onclick={() => copyNotify(s.clientDns)}>
				<Copy aria-hidden="true" />
			</IconButton>
			<Button variant="link" ariaExpanded={where} ariaControls={id} onclick={() => (where = !where)}>{m.m_shoes_dns_where()}</Button>
		</div>
	{/if}
</EngineBar>
{#if answers}
	<div {id} hidden={!where}><Notice>{m.m_shoes_dns_text()}</Notice></div>
{/if}

{#if view === 'busy'}
	<Notice
		tone="warn"
		text={outside ? m.m_shoes_busy_firc() : m.m_shoes_busy_text({ name: holder })}
		command={outside ? STOP_FIRC : undefined}
		actions={outside ? recheck : undefined}
	>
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

<!-- И без права: уборка могла сорваться, а закрытые адреса остались на роутере. Обычный запуск — дело секунд: не пугаем. -->
{#if !s.ready && s.blocked.length > 0 && (view !== 'starting' || s.lastError)}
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

{#if !answers && view !== 'busy' && !noRules}
	<p class="line kv-muted">
		{view === 'failed' ? m.m_shoes_dns_down({ dns: s.clientDns }) : m.m_shoes_dns_remove({ dns: s.clientDns })}
	</p>
{/if}

<!-- С отказом запись стоит до следующего повода. -->
{#if s.pendingRoutes > 0 && !s.routesError}
	<p class="line kv-muted" role="status">{m.m_shoes_pending_routes({ count: s.pendingRoutes })}</p>
{/if}

<style>
	.dns {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0 6px;
		font-size: 14px;
		color: var(--color-text-secondary);
	}

	.dns b {
		color: var(--color-text-primary);
	}

	b {
		font-weight: 500;
	}

	.line {
		margin: 10px 0 0;
	}
</style>
