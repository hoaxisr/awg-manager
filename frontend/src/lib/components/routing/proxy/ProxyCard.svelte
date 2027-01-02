<!-- Карточка прокси у обоих движков: шапка, строки движка, где используется и действия. -->
<script lang="ts" module>
	export interface ProxyUse {
		title: string;
		href: string;
		icon: string;
	}

	export interface ProxyAction {
		label: string;
		onclick: () => void;
		busy?: boolean;
		disabled?: boolean;
	}
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Badge, Button, RowMenu, RowMenuItem, Toggle } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';

	interface Props {
		icon: string;
		title: string;
		/** Что это: «По ссылке подписки», «Подбирает способ сам». */
		note: string;
		/** Страница прокси; без неё название — не ссылка. */
		href?: string;
		badge?: { state: 'ok' | 'off' | 'warn' | 'err'; text: string };
		enabled: boolean;
		/** Идёт запись этой карточки. */
		busy?: boolean;
		/** Менять нельзя: выключатель неподвижен, меню и действий нет. */
		locked?: boolean;
		usedBy?: ProxyUse[];
		actions?: ProxyAction[];
		ontoggle: (on: boolean) => void;
		/** Без него пункта «Перезапустить» нет. */
		onrestart?: () => void;
		onremove?: () => void;
		/** Строки: узлы, запас, сайты, неполадки. */
		children?: Snippet;
	}

	let {
		icon,
		title,
		note,
		href,
		badge,
		enabled,
		busy = false,
		locked = false,
		usedBy = [],
		actions = [],
		ontoggle,
		onrestart,
		onremove,
		children,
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
		<span class="icon"><EntityIcon name={icon} size={40} /></span>
		<div class="name">
			{#if href}<a class="kv-link" {href}>{title}</a>{:else}<strong>{title}</strong>{/if}
			<small>{note}</small>
		</div>
		{#if badge}<span class="badge"><Badge state={badge.state}>{badge.text}</Badge></span>{/if}
		<span class="toggle">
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
		</span>
		{#if !locked && (onrestart || onremove)}
			<span class="menu"><RowMenu ariaLabel={m.m_proxy_menu({ name: title })} {menu} /></span>
		{/if}
	</header>
	{#if children}<div class="rows">{@render children()}</div>{/if}
	{#if usedBy.length || actions.length}
		<div class="bottom">
			{#if usedBy.length}
				<div class="uses">
					<small>{m.m_proxy_used_by()}</small>
					{#each usedBy as use (use.href)}
						<a class="kv-link use" href={use.href}><EntityIcon name={use.icon} size={20} />{use.title}</a>
					{/each}
				</div>
			{/if}
			{#if actions.length}
				<div class="actions">
					{#each actions as action (action.label)}
						<Button variant="link" loading={action.busy} disabled={action.disabled} onclick={action.onclick}>{action.label}</Button>
					{/each}
				</div>
			{/if}
		</div>
	{/if}
</article>

<style>
	article {
		display: flex;
		flex-direction: column;
		container: proxy-card / inline-size;
		min-width: 0;
		padding: 16px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		font-size: 14px;
	}

	header {
		display: grid;
		/* Имени — не меньше 40 %: длинная плашка переносится сама, а «Работает» помещается и в самой узкой карточке. */
		grid-template-columns: auto minmax(40%, 1fr) minmax(0, auto) auto auto;
		grid-template-areas: 'icon name badge toggle menu';
		align-items: center;
		column-gap: 12px;
		margin-bottom: 12px;
	}

	.icon {
		grid-area: icon;
		display: inline-flex;
	}

	.name {
		grid-area: name;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.badge {
		grid-area: badge;
		min-width: 0;
	}

	.badge > :global(*) {
		white-space: normal;
	}

	.toggle {
		grid-area: toggle;
	}

	.menu {
		grid-area: menu;
	}

	/* Узко: плашка состояния — своей строкой под шапкой. */
	@container proxy-card (max-width: 420px) {
		header {
			grid-template-columns: auto 1fr auto auto;
			grid-template-areas:
				'icon name toggle menu'
				'badge badge badge badge';
			row-gap: 8px;
		}

		.badge {
			justify-self: start;
		}
	}

	.name a,
	.name strong {
		display: block;
		font-size: 16px;
		font-weight: 500;
	}

	.rows > :global(*) {
		padding: 8px 0;
		border-top: 1px solid var(--color-border);
	}

	/* Низ прижат: карточки одного ряда одной высоты. */
	.bottom {
		margin-top: auto;
	}

	.uses,
	.actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 6px 14px;
		padding: 10px 0;
		border-top: 1px solid var(--color-border);
	}

	.actions {
		padding-bottom: 0;
		column-gap: 18px;
	}

	.use {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
