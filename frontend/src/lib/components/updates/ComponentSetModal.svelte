<!-- Окно «Набор компонентов»: галочки складываются в одну операцию ядра. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { applySet, type ModuleRow } from '$lib/api/coreModules';
	import { locale, m } from '$lib/i18n';
	import { SaveError } from '$lib/components/layout';
	import { Button, Checkbox, Modal } from '$lib/components/ui';
	import { formatBytes } from '$lib/utils/format';
	import ComponentPickRow from './ComponentPickRow.svelte';
	import type { ComponentsState } from './componentsState.svelte';
	import EngineSwapConfirm from './EngineSwapConfirm.svelte';
	import { pick, swapOf, tightSwap } from './replace';
	import { Request } from '$lib/utils/request.svelte';
	import ThirdPartySection from './ThirdPartySection.svelte';
	import { carryChecked, initialChecked, pickGroups, pickSummary, refusal, titleOf } from './view';

	interface Props {
		state: ComponentsState;
		onclose: () => void;
	}

	// `state` в разметке занял бы имя руны.
	let { state: components, onclose }: Props = $props();

	const list = $derived(components.list ?? []);
	const catalog = $derived(components.catalog);

	/** Список, к которому относятся галочки. */
	let known: ModuleRow[] = untrack(() => list);
	let checked = $state.raw(untrack(() => initialChecked(known)));
	$effect.pre(() => {
		const next = list;
		checked = untrack(() => carryChecked(known, next, checked));
		known = next;
	});

	const groups = $derived(catalog ? pickGroups(list, catalog, checked, locale.current) : []);
	const summary = $derived(catalog ? pickSummary(list, catalog, checked) : null);
	const changed = $derived(summary !== null && summary.install.length + summary.uninstall.length > 0);
	const swap = $derived(catalog && summary ? swapOf(list, catalog, summary) : null);
	/** Снимаемые без замены: у заменяемого настройки остаются всегда. */
	const removed = $derived(summary?.uninstall.filter((name) => name !== swap?.old) ?? []);
	let asking = $state(false);
	/** Снимаемые, которые за собой не уберут. */
	const messy = $derived(list.filter((r) => summary?.uninstall.includes(r.name) && r.hookless).map((r) => r.title[locale.current]));
	const lacking = $derived(summary?.lacking ?? 0);
	/** Не хватает — ядро сотрёт скачанный сторонний, если он ждёт; мало и с ним — откажет всему набору. */
	const dropping = $derived(Boolean(catalog?.pending && summary?.tight && lacking <= catalog.pending.diskBytes));

	/** Загрузка стороннего видна в его разделе. */
	const installing = $derived(Boolean(catalog?.operation && catalog.operation.kind !== 'probe'));

	let withSettings = $state(false);
	// Галочка скрыта, пока нечего снимать, и появляться включённой не должна.
	$effect.pre(() => {
		if (!removed.length) withSettings = false;
	});
	const apply = new Request();

	const title = (name: string) => (catalog ? titleOf(name, list, catalog, locale.current) : name);
	const size = (bytes: number) => formatBytes(bytes, 1);

	async function send(): Promise<void> {
		asking = false;
		if (!summary) return;
		const { install, uninstall } = summary;
		const settings = (name: string) => (withSettings && removed.includes(name) ? 'delete' : 'keep');
		const replacing = swap;
		if (await apply.run(() => applySet(install, uninstall.map((name) => ({ name, settings: settings(name) }))))) {
			components.swap = replacing;
			onclose();
		}
		await components.reload();
	}
</script>

<Modal
	open
	title={m.components_set_title()}
	description={m.components_set_desc()}
	variant="editor"
	size="wide"
	hasUnsavedChanges={() => changed}
	{onclose}
>
	{#if catalog && !catalog.modules.length}<p class="unread">{m.components_catalog_unread()}</p>{/if}
	{#each groups as group (group.id)}
		<h3 class="group">{group.label}</h3>
		{#each group.items as item (item.name)}
			<ComponentPickRow
				{item}
				note={swap?.next === item.name ? m.components_replaces({ name: title(swap.old) }) : undefined}
				ontoggle={(on) => catalog && (checked = pick(list, catalog, checked, item.name, on))}
			/>
		{/each}
	{/each}

	{#if summary && summary.freeBefore !== null && summary.freeAfter !== null}
		<p class="free" class:lacking>
			{#if lacking}
				{m.components_free_lacking({ free: size(summary.freeBefore), lacking: size(lacking) })}
			{:else if changed}
				{m.components_free_after({ free: size(summary.freeBefore), after: size(summary.freeAfter) })}
			{:else}
				{m.components_free({ free: size(summary.freeBefore) })}
			{/if}
		</p>
		{#if dropping}<p class="free">{m.components_free_dropping()}</p>{/if}
	{/if}

	{#if messy.length}<p class="field-callout-warn">{m.components_set_messy({ names: messy.join(', ') })}</p>{/if}
	{#if removed.length}
		<div class="settings"><Checkbox label={m.components_with_settings()} checked={withSettings} onchange={(on) => (withSettings = on)} /></div>
		<p class="free">{withSettings ? m.components_settings_deleted() : m.components_settings_kept()}</p>
	{/if}

	{#if installing}<p class="free">{m.components_apply_later()}</p>{/if}
	{#if apply.error}
		<div class="error"><SaveError title={m.failure_not_done()} {...refusal(apply.error, title, 'set')} /></div>
	{/if}

	<div class="kv-actions">
		<Button
			variant="primary"
			size="md"
			loading={apply.busy}
			disabled={!changed || (lacking > 0 && !dropping) || Boolean(catalog?.operation)}
			onclick={() => (swap ? (asking = true) : void send())}>{m.common_apply()}</Button
		>
		<Button variant="secondary" size="md" disabled={apply.busy} onclick={onclose}>{m.common_cancel()}</Button>
	</div>

	<!-- Ход принятой установки — на странице. Отмеченное, но не применённое закрытие потеряло бы. -->
	<ThirdPartySection
		state={components}
		onconfirmed={() => {
			if (!changed) onclose();
		}}
	/>
</Modal>

{#if asking && swap && catalog}
	<EngineSwapConfirm {swap} {title} tight={tightSwap(catalog, swap)} onconfirm={() => void send()} onclose={() => (asking = false)} />
{/if}

<style>
	.unread {
		margin: 0 0 14px;
		font-size: 14px;
	}

	.group {
		margin: 0;
		padding: 10px 12px;
		background: var(--color-bg-tertiary);
		font-size: 14px;
		font-weight: 500;
		color: var(--color-text-primary);
	}

	.free {
		margin: 14px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.field-callout-warn {
		margin-top: 14px;
		font-size: 13px;
	}

	.lacking {
		color: var(--color-error);
	}

	/* У галочки свои 7px сверху и снизу. */
	.settings {
		width: fit-content;
		margin-top: 7px;
	}

	.settings + .free {
		margin: 0 0 0 28px;
	}

	.error {
		margin-top: 14px;
	}

	.kv-actions {
		margin-top: 20px;
	}

	@media (max-width: 640px) {
		.kv-actions > :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>
