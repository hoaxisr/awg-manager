<!-- Сама панель через KeenDNS: своё имя, заведённое на роутере или никакого. -->
<script lang="ts">
	import { removePublication, type Publications } from '$lib/api/externalAccess';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { foreignHost, leadsToPanel } from '$lib/utils/keendns';
	import AccessAddress from './AccessAddress.svelte';
	import AccessNotice from './AccessNotice.svelte';
	import AccessStatus from './AccessStatus.svelte';
	import AccessTable from './AccessTable.svelte';
	import DisconnectModal from './DisconnectModal.svelte';
	import NameCells from './NameCells.svelte';
	import type { NameRetry } from './nameRetry.svelte';
	import OpenPanelModal from './OpenPanelModal.svelte';
	import { panelReason } from './reasons';
	import RetryRefusal from './RetryRefusal.svelte';

	interface Props {
		names: Publications;
		/** Адреса, на которых панель слушает. */
		addresses: string[];
		component: (name: string) => string;
		retry: NameRetry;
		reload: () => Promise<void>;
	}

	let { names, addresses, component, retry, reload }: Props = $props();

	const panel = $derived(names.panel);
	const host = $derived(panel?.fqdn ?? panel?.name ?? '');
	/** Роутер не прочитан — про имя KeenDNS сказать нечего. */
	const noDns = $derived(!names.error && !names.keendns.configured);
	const manual = $derived(panel ? [] : leadsToPanel(names, addresses));
	const columns = $derived([m.extaccess_col_address(), m.extaccess_col_state(), '']);

	let ask = $state<'open' | 'disconnect' | null>(null);
	/** Каждое окно закрывает только себя: ответ на отключение приходит и после того, как открыли другое. */
	const close = (which: typeof ask) => {
		if (ask === which) ask = null;
	};
	// Имя сняли в другой вкладке: заведут снова — вопрос сам не всплывёт.
	$effect(() => {
		if (!panel) close('disconnect');
	});
</script>

{#snippet link(address: string)}
	<a class="kv-link" href="https://{address}" target="_blank" rel="noopener"><AccessAddress text={address} /></a>
{/snippet}

{#if panel || !names.error}
	<section class="kv-section">
		<h2 class="kv-title">{m.extaccess_panel_title()}</h2>
		{#if noDns}
			<AccessNotice title={m.extaccess_nodns_title()} text={m.extaccess_panel_nodns()} />
		{:else}
			<p class="kv-desc">{manual.length ? m.extaccess_panel_manual() : m.extaccess_panel_desc()}</p>
		{/if}
		{#if panel}
			<AccessTable {columns}>
				<tr>
					<td>{#if panel.fqdn}{@render link(panel.fqdn)}{:else}{host}{/if}</td>
					<NameCells
						state={panel.state}
						reason={noDns || !panel.reason ? undefined : panelReason(panel.name, panel.reason)}
						{retry}
						section="panel"
						onDisconnect={() => (ask = 'disconnect')}
					/>
				</tr>
			</AccessTable>
			<RetryRefusal {retry} section="panel" broken={panel.state !== 'applied'} />
		{:else if manual.length}
			<AccessTable columns={columns.slice(0, 2)}>
				{#each manual as row (row.name)}
					<tr>
						<td>{@render link(foreignHost(names, row.name))}</td>
						<td><AccessStatus dot="success" text={m.extaccess_panel_manual_state()} /></td>
					</tr>
				{/each}
			</AccessTable>
		{:else if !noDns}
			<div class="kv-actions">
				<Button variant="primary" size="md" onclick={() => (ask = 'open')}>{m.extaccess_panel_open()}</Button>
			</div>
		{/if}
	</section>
{/if}

{#if ask === 'open'}
	<OpenPanelModal domain={names.keendns.name} {component} {reload} onClose={() => close('open')} />
{:else if ask === 'disconnect' && panel}
	<DisconnectModal
		title={m.extaccess_disconnect_title({ address: host })}
		message={m.extaccess_panel_disconnect_text()}
		send={() => removePublication(panel.name)}
		{reload}
		onClose={() => close('disconnect')}
	>
		{#if host.toLowerCase() === location.hostname}
			<AccessNotice title={m.extaccess_panel_here_title()} text={m.extaccess_panel_here_text()} />
		{/if}
	</DisconnectModal>
{/if}
