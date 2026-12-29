<!-- Карточка прокси у обоих движков: название с выключателем и меню, строки состояния и где используется. -->
<script lang="ts">
	import { RowMenu, RowMenuItem, StatusDot, Toggle } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import type { ProxyRow, ProxyUse } from './rows';

	interface Props {
		icon: string;
		title: string;
		/** Что это: «По ссылке подписки», «Подбирает способ сам». */
		note: string;
		/** Страница прокси; без неё название — не ссылка. */
		href?: string;
		enabled: boolean;
		/** Идёт запись этой карточки. */
		busy?: boolean;
		/** Менять нельзя: выключатель неподвижен, меню нет. */
		locked?: boolean;
		rows?: ProxyRow[];
		usedBy?: ProxyUse[];
		ontoggle: (on: boolean) => void;
		/** Без него пункта «Перезапустить» нет. */
		onrestart?: () => void;
		onremove?: () => void;
	}

	let {
		icon,
		title,
		note,
		href,
		enabled,
		busy = false,
		locked = false,
		rows = [],
		usedBy = [],
		ontoggle,
		onrestart,
		onremove,
	}: Props = $props();
</script>

{#snippet menu(close: () => void)}
	{#if onrestart}
		<RowMenuItem {close} disabled={!enabled || busy} onclick={onrestart}>{m.m_proxy_restart()}</RowMenuItem>
	{/if}
	{#if onremove}
		<RowMenuItem {close} disabled={busy} onclick={onremove} danger divider={!!onrestart}>{m.common_delete()}</RowMenuItem>
	{/if}
{/snippet}

<article aria-label={title}>
	<header>
		<EntityIcon name={icon} size={40} />
		<div class="name">
			{#if href}<a class="kv-link" {href}>{title}</a>{:else}<strong>{title}</strong>{/if}
			<small>{note}</small>
		</div>
		<Toggle
			size="sm"
			spinner="overlay"
			controlled
			checked={enabled}
			loading={busy}
			disabled={locked || busy}
			ariaLabel={m.m_proxy_toggle({ name: title })}
			onchange={ontoggle}
		/>
		{#if !locked && (onrestart || onremove)}
			<RowMenu ariaLabel={m.m_proxy_menu({ name: title })} {menu} />
		{/if}
	</header>
	{#each rows as row, i (i)}
		<div class="row">
			{#if row.dot}<StatusDot variant={row.dot} />{/if}
			<div class="text">
				{#if row.title}<span>{row.title}</span>{/if}
				{#if row.note}<small>{row.note}</small>{/if}
			</div>
		</div>
	{/each}
	{#if usedBy.length}
		<div class="row">
			<div class="text">
				<small>{m.m_proxy_used_by()}</small>
				{#each usedBy as use (use.href)}<a class="kv-link" href={use.href}>{use.title}</a>{/each}
			</div>
		</div>
	{/if}
</article>

<style>
	article {
		min-width: 0;
		padding: 16px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		font-size: 14px;
	}

	header {
		display: flex;
		align-items: center;
		gap: 12px;
		margin-bottom: 12px;
	}

	.name,
	.text {
		flex: 1;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.name a,
	.name strong {
		display: block;
		font-size: 16px;
		font-weight: 500;
	}

	.row {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 9px 0;
		border-top: 1px solid var(--color-border);
	}

	.row:last-child {
		padding-bottom: 0;
	}

	.text a {
		display: block;
		width: fit-content;
		max-width: 100%;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
