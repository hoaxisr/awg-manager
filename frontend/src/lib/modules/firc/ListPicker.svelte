<!-- Какие списки добавить: сервисы из каталога роутера и свой список по ссылке. -->
<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import ServiceTiles from '$lib/components/routing/ServiceTiles.svelte';
	import { LoadingSpinner } from '$lib/components/layout';
	import { Button, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { errorView } from './errors';
	import { listCatalog } from './groupsApi';
	import type { GroupList } from './groupTypes';
	import { available, everything, listsFor, newList, readListUrl } from './services';

	interface Props {
		/** Списки группы: второй с тем же адресом `fircd` не примет. */
		have?: GroupList[];
		/** Отмеченные плитки. */
		chosen?: string[];
		/** Что будет добавлено. */
		lists?: GroupList[];
		/** `false` — в поле ссылки недописанное или повтор. */
		ready?: boolean;
		/** Введено хоть что-то. */
		touched?: boolean;
		/** Ссылки рядом с «Список по ссылке». */
		links?: Snippet;
	}

	let { have = [], chosen = $bindable([]), lists = $bindable([]), ready = $bindable(true), touched = $bindable(false), links }: Props = $props();

	const catalog = new Loaded(listCatalog);
	onMount(() => void catalog.reload());
	const items = $derived(catalog.data ? available(catalog.data) : []);
	const extra = $derived(catalog.data ? everything(catalog.data) : []);

	let byUrl = $state(false);
	let text = $state('');
	/** Из поля уже ушли: в недописанном ошибку не ищем. */
	let left = $state(false);

	const url = $derived(readListUrl(text));
	const known = $derived(url !== null && have.some((l) => l.url === url));
	const error = $derived(known ? m.m_firc_list_url_known() : left && text.trim() && !url ? m.m_firc_list_url_bad() : undefined);

	/** Номер новому списку даётся один раз, а не на каждый пересчёт. */
	const picked = $derived(catalog.data ? listsFor(chosen, catalog.data) : []);
	const own = $derived(url && !known ? newList(url) : null);
	$effect(() => {
		const all = own ? [...picked.filter((l) => l.url !== own.url), own] : picked;
		lists = all.filter((l) => !have.some((x) => x.url === l.url));
		ready = !text.trim() || (url !== null && !known);
		touched = chosen.length > 0 || text.trim() !== '';
	});
</script>

{#if catalog.data}
	<ServiceTiles {items} {extra} {chosen} searchLabel={m.m_firc_service_search()} onchange={(ids) => (chosen = ids)} />
{:else if catalog.error}
	<Notice tone="error" details={errorView(catalog.error)?.details}>{m.m_firc_catalog_failed()}</Notice>
{:else}
	<LoadingSpinner />
{/if}
<div class="kv-links">
	{@render links?.()}
	{#if !byUrl}<Button variant="link" onclick={() => (byUrl = true)}>{m.m_firc_list_by_url()}</Button>{/if}
</div>
{#if byUrl}
	<Input
		label={m.m_firc_list_url()}
		value={text}
		{error}
		spellcheck={false}
		autofocus
		oninput={(v) => (text = v)}
		onblur={() => (left = true)}
		fullWidth
	/>
{/if}
