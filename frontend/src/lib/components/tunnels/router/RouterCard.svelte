<!-- Карточка туннеля роутера: состояние и маскировка. Одна запись на компонент: другой id — новый. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { ApiError } from '$lib/api/core';
	import { getRouterTunnel, listRouterTunnels, putAsc, type RouterAsc } from '$lib/api/routerTunnels';
	import { EmptyState, LoadError, LoadingSpinner, PageContainer, PageHeader, SaveError } from '$lib/components/layout';
	import { BackLink, Button, ConfirmModal, LeaveGuard, SaveBar } from '$lib/components/ui';
	import { Draft } from '$lib/utils/draft.svelte';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { emptyAsc } from '$lib/utils/confAsc';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import TunnelPageTitle from '../TunnelPageTitle.svelte';
	import { m } from '$lib/i18n';
	import RouterMask from './RouterMask.svelte';
	import RouterState from './RouterState.svelte';

	let { id }: { id: string } = $props();

	// Компонент пересоздают на другой id.
	// svelte-ignore state_referenced_locally
	const card = new Loaded(() => getRouterTunnel(id));

	let askClear = $state(false);
	/** Карточка не читается, но запись в списке с маскировкой: снять её можно и так. */
	let unreadable = $state(false);

	const draft = new Draft<RouterAsc>(() => card.data?.asc);
	const gone = $derived(card.error instanceof ApiError && card.error.code === 'not_found');
	const dirty = $derived(!gone && draft.dirty);

	onMount(() => {
		void card.reload();
		return onResourceInvalidated('router-tunnels', () => void card.reload());
	});

	$effect(() => {
		const e = card.error;
		if (card.data || !(e instanceof ApiError && e.code === 'unavailable')) return;
		listRouterTunnels().then((list) => (unreadable = list.some((t) => t.id === id && t.awg))).catch(() => null);
	});

	/** Пустое числовое поле — ноль. */
	const bodyOf = (f: RouterAsc): RouterAsc => ({
		...f,
		jc: Number(f.jc),
		jmin: Number(f.jmin),
		jmax: Number(f.jmax),
		s1: Number(f.s1),
		s2: Number(f.s2),
		s3: Number(f.s3),
		s4: Number(f.s4),
	});

	function write(body: RouterAsc, done: () => void): void {
		void draft.write(async () => {
			await putAsc(id, body);
			done();
			await card.reload();
		});
	}

	function save(): void {
		const sent = { ...draft.form! };
		const body = bodyOf(sent);
		write(body, () => draft.accept(sent, body));
	}

	function clear(): void {
		askClear = false;
		write(emptyAsc(), () => {
			draft.reset(emptyAsc());
			unreadable = false;
		});
	}

	const t = $derived(card.data);
</script>

<TunnelPageTitle name={t?.name} />

<PageContainer>
	<BackLink href="/tunnels" label={m.nav_item_tunnels()} />
	{#if gone}
		<EmptyState title={m.tunnel_card_missing()} />
	{:else if t && draft.form}
		<PageHeader title={t.name} description={m.router_card_desc()} />
		{#if card.error}
			<LoadError title={m.tunnel_detail_load_failed()} error={card.error} onretry={() => card.reload()} />
		{/if}
		<RouterState tunnel={t} />
		<RouterMask bind:form={() => draft.form!, (v) => (draft.form = v)} awg3={t.awg3} onclear={t.awg ? () => (askClear = true) : undefined} />
		{#if !dirty}<SaveError error={draft.refused} />{/if}
		<SaveBar {dirty} saving={draft.saving} note={m.router_card_save_note()} onsave={save} oncancel={draft.discard}>
			<SaveError error={draft.refused} />
		</SaveBar>
	{:else if card.error}
		<LoadError title={m.tunnel_detail_load_failed()} error={card.error} onretry={() => card.reload()} />
		{#if unreadable}
			<div class="kv-links">
				<Button variant="link-danger" disabled={draft.saving} onclick={() => (askClear = true)}>{m.router_card_clear()}</Button>
			</div>
			<SaveError error={draft.refused} />
		{/if}
	{:else}
		<LoadingSpinner />
	{/if}
</PageContainer>

<ConfirmModal
	open={askClear}
	title={m.router_card_clear_title()}
	message={m.router_card_clear_text({ name: t?.name ?? id })}
	secondary={t?.awg3 !== false ? m.router_card_clear_awg3() : undefined}
	confirmLabel={m.router_card_clear_confirm()}
	onConfirm={clear}
	onClose={() => (askClear = false)}
/>

<LeaveGuard {dirty} text={m.editor_discard_message()} cancelLabel={m.routing_page_stay()} ondiscard={draft.discard} />
