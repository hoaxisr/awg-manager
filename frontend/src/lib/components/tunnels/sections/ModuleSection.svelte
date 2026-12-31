<!-- Раздел «Туннели компонентов»: подключениями управляют компоненты, правка проверки — в карточке. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import type { ModuleTunnel } from '$lib/api/moduleTunnels';
	import { checkNow } from '$lib/api/tunnels';
	import { RowMenuItem } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { moduleTitle, modules } from '$lib/stores/modules';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { toggleModuleTunnel } from '$lib/utils/setModuleTunnelEnabled';
	import type { TunnelColumn, TunnelRowView } from '../table/types';
	import ListSection from './ListSection.svelte';
	import { moduleRows, moduleTunnelHref, sortFilterModule } from './moduleRows';

	interface Props {
		/** Весь список; `null` — ещё не прочитан. */
		list: ModuleTunnel[] | null;
		/** Отказ последнего чтения. */
		error: unknown;
		query: string;
		onretry: () => unknown;
	}

	let { list, error, query, onretry }: Props = $props();

	let busy = $state<Record<string, boolean>>({});
	const byId = $derived(new Map((list ?? []).map((t) => [t.id, t])));

	const columns: TunnelColumn[] = $derived([
		{ id: 'type', label: m.tunnels_col_type() },
		{ id: 'state', label: m.tunnels_col_state() },
		{ id: 'text', key: 'check', label: m.tunnel_card_check_section(), phone: true },
		{ id: 'traffic', label: m.tunnels_col_traffic() },
	]);

	async function toggle(t: ModuleTunnel): Promise<void> {
		if (busy[t.id]) return;
		busy[t.id] = true;
		await toggleModuleTunnel(t);
		delete busy[t.id];
	}

	const title = (name: string) => moduleTitle($modules.data, name, locale.current);
	const rows = (asc: boolean) => moduleRows(sortFilterModule(list ?? [], query, asc), { busy, title, toggle: (t) => void toggle(t) });

	async function check(id: string): Promise<void> {
		try {
			await checkNow(id);
		} catch (e) {
			notifyActionFailure(m.tunnel_checks_now_failed(), e);
		}
	}
</script>

{#snippet rowMenu(row: TunnelRowView, close: () => void)}
	{@const t = byId.get(row.key)}
	{#if t}
		<RowMenuItem {close} onclick={() => goto(moduleTunnelHref(t.id))}>{m.tunnel_card_check_section()}</RowMenuItem>
		{#if t.check.state !== 'off' && t.check.state !== 'paused'}
			<RowMenuItem {close} onclick={() => void check(t.id)}>{m.tunnel_checks_now()}</RowMenuItem>
		{/if}
		{#if t.href}
			{@const href = t.href}
			<RowMenuItem {close} onclick={() => goto(href)}>{m.tunnels_module_open()}</RowMenuItem>
		{/if}
	{/if}
{/snippet}

<ListSection
	title={m.tunnels_module_section_title()}
	description={m.tunnels_module_section_desc()}
	failed={m.tunnels_module_load_failed()}
	{columns}
	{rows}
	{error}
	{onretry}
	menu={rowMenu}
/>
