<!-- Какие списки добавить: готовые наборы, остальное из каталога роутера и свой список по ссылке. -->
<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import SetPicker from '$lib/components/routing/sets/SetPicker.svelte';
	import { listKey, type ReadySet } from '$lib/components/routing/sets/sets';
	import { Button, Input } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { errorView } from './errors';
	import { MAX_LISTS } from './groupProblems';
	import { listCatalog } from './groupsApi';
	import type { GroupList } from './groupTypes';
	import { everything, listsFor, newList, readListUrl } from './services';

	interface Props {
		/** Списки группы: второй с тем же адресом `fircd` не примет. */
		have?: GroupList[];
		/** Отмеченные плитки. */
		chosen?: string[];
		/** Что будет добавлено. */
		lists?: GroupList[];
		/** `false` — в поле ссылки недописанное или повтор, либо списков больше, чем берёт группа. */
		ready?: boolean;
		/** На сколько больше. */
		excess?: number;
		/** Введено хоть что-то. */
		touched?: boolean;
		/** Ссылки рядом с «Список по ссылке». */
		links?: Snippet;
	}

	let { have = [], chosen = $bindable([]), lists = $bindable([]), ready = $bindable(true), excess = $bindable(0), touched = $bindable(false), links }: Props = $props();

	const catalog = new Loaded(listCatalog);
	onMount(() => void catalog.reload());
	const extra = $derived(catalog.data ? everything(catalog.data) : []);

	let byUrl = $state(false);
	let text = $state('');
	/** Из поля уже ушли: в недописанном ошибку не ищем. */
	let left = $state(false);

	const there = (url: string) => have.some((l) => listKey(l.url) === listKey(url));
	const noticeOf = (x: ReadySet) => (x.block ? m.m_firc_sets_block({ block: m.m_firc_target_block() }) : x.notice?.[locale.current]);

	const url = $derived(readListUrl(text));
	const known = $derived(url !== null && there(url));
	const error = $derived(known ? m.m_firc_list_url_known() : left && text.trim() && !url ? m.m_firc_list_url_bad() : undefined);

	/** Номер новому списку даётся один раз, а не на каждый пересчёт. */
	const picked = $derived(listsFor(chosen, catalog.data));
	const own = $derived(url && !known ? newList(url) : null);
	$effect(() => {
		const all = own ? [...picked.filter((l) => listKey(l.url) !== listKey(own.url)), own] : picked;
		const added = all.filter((l) => !there(l.url));
		const over = added.length ? Math.max(0, have.length + added.length - MAX_LISTS) : 0;
		lists = added;
		excess = over;
		ready = (!text.trim() || (url !== null && !known)) && over === 0;
		touched = chosen.length > 0 || text.trim() !== '';
	});
</script>

<SetPicker {chosen} onchange={(ids) => (chosen = ids)} searchLabel={m.m_firc_service_search()} {there} {noticeOf} {extra} {status} />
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

{#snippet status()}
	{#if catalog.error}
		<Notice tone="error" details={errorView(catalog.error)?.details}>{m.m_firc_catalog_failed()}</Notice>
	{:else if !catalog.data}
		<p>{m.m_firc_catalog_loading()}</p>
	{/if}
{/snippet}

<style>
	p {
		margin: 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
