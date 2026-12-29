<!-- Общий верх страниц прокси: шапка, чтение списка и состояния; при выключенной маршрутизации — только об этом. -->
<script lang="ts">
	import { onMount, untrack, type Snippet } from 'svelte';
	import { LoadError, LoadingSpinner, PageContainer, PageHeader } from '$lib/components/layout';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { BackLink } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { ProxyPageStore } from './page.svelte';
	import { proxyErrorText } from './proxyWords';

	interface Props {
		store: ProxyPageStore;
		/** Без него заголовок — название пункта меню. */
		title?: string;
		back?: { href: string; label: string };
		description?: string;
		children: Snippet;
	}

	let { store, title, back, description, children }: Props = $props();

	onMount(() => untrack(() => store.start()));

	/** Право на маршруты у модуля — движок включён; иначе он ни за что не отвечает. */
	const on = $derived(store.state?.right.held);
</script>

<PageContainer>
	{#if back}<div><BackLink href={back.href} label={back.label} /></div>{/if}
	<PageHeader {title} {description} />

	{#if store.stateError}
		<LoadError title={m.m_shoes_load_state()} error={store.stateError} onretry={store.loadState} />
	{/if}
	{#if on === false}
		<Notice>
			{m.m_firc_proxy_off()}
			{#snippet actions()}
				<a class="kv-link" href="/engine/shoes">{m.m_firc_to_routing()}</a>
			{/snippet}
		</Notice>
	{:else if on}
		{#if store.proxies.error}
			<LoadError title={m.m_firc_proxy_load()} error={store.proxies.error} onretry={store.proxies.load} />
		{/if}
		{#if store.error !== null}
			<div class="gap"><Notice tone="error">{proxyErrorText(store.error, store.model ?? undefined)}</Notice></div>
		{/if}
		{#if store.notice}<div class="gap"><Notice tone="warn">{store.notice}</Notice></div>{/if}
		{#if store.proxies.list}
			{@render children()}
		{:else if !store.proxies.error}
			<LoadingSpinner />
		{/if}
	{:else if !store.stateError}
		<LoadingSpinner />
	{/if}
</PageContainer>

<style>
	.gap {
		margin-bottom: 12px;
	}
</style>
