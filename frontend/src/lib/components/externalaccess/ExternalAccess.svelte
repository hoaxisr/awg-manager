<!-- Что компоненты открыли наружу: порты, имена KeenDNS и чужие имена роутера. -->
<script lang="ts">
	import { closePort, removePublication, type PortRow, type PublicationRow } from '$lib/api/externalAccess';
	import { locale, m } from '$lib/i18n';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, type StatusDotVariant } from '$lib/components/ui';
	import { modules } from '$lib/stores/modules';
	import { foreignHost, opensPanel, upstreamAddress } from '$lib/utils/keendns';
	import AccessAddress from './AccessAddress.svelte';
	import AccessNotice from './AccessNotice.svelte';
	import AccessStatus from './AccessStatus.svelte';
	import AccessTable from './AccessTable.svelte';
	import DisconnectModal from './DisconnectModal.svelte';
	import NameCells from './NameCells.svelte';
	import PanelAccess from './PanelAccess.svelte';
	import type { ReasonView } from '$lib/utils/reasonView';
	import { portReason, publicationReason, unreadRouter } from './reasons';
	import RetryRefusal from './RetryRefusal.svelte';
	import type { AccessState } from './state.svelte';

	interface Props {
		state: AccessState;
	}

	// `state` в разметке занял бы имя руны.
	let { state: access }: Props = $props();

	const ports = $derived(access.ports.data ?? []);
	const names = $derived(access.names.data);
	const items = $derived(names?.items ?? []);
	/** Роутер не прочитан — про имя KeenDNS и чужие записи сказать нечего. */
	const read = $derived(names !== null && !names.error);
	const noDns = $derived(read && !names!.keendns.configured);
	const addresses = $derived(access.listen.data?.addresses ?? []);
	/** Записи, открывающие панель из интернета, — в её разделе, пока своего имени у неё нет. */
	const manual = $derived(names && !names.panel ? opensPanel(names, addresses) : []);
	const foreign = $derived(read && !noDns ? names!.foreign.filter((f) => !manual.includes(f)) : []);
	const empty = $derived(access.ports.data?.length === 0 && read && items.length === 0);
	const listenSettled = $derived(!!access.listen.data || !!access.listen.error);
	const loading = $derived((!access.ports.data && !access.ports.error) || (!names && !access.names.error) || !listenSettled);

	const PORT_STATES: Record<PortRow['state'], { dot: StatusDotVariant; text: () => string }> = {
		applied: { dot: 'success', text: m.extaccess_port_open },
		not_applied: { dot: 'error', text: m.extaccess_port_failed },
		removed: { dot: 'muted', text: m.extaccess_port_closed },
	};

	function component(name: string): { title: string; href?: string } {
		// Только названия и ссылки: отказ не показываем, остаются имена.
		const found = $modules.data?.find((r) => r.name === name);
		return found ? { title: found.title[locale.current], href: found.menu[0]?.href } : { title: name };
	}

	type Route = PublicationRow['routes'][number] | undefined;

	/** Строка на каждый путь имени; без владельцев — одна. */
	const rows = $derived(
		items.flatMap((item) =>
			(item.routes.length ? item.routes : [undefined]).map((route: Route) => ({
				item,
				route,
				key: `${item.name} ${route?.pathPrefix ?? ''}`,
				host: item.fqdn ?? item.name,
				path: route && route.pathPrefix !== '/' ? route.pathPrefix : '',
			})),
		),
	);

	function why(item: PublicationRow, route: Route): ReasonView | undefined {
		// Об имени KeenDNS говорит плашка над таблицей.
		if (noDns) return undefined;
		if (item.reason) return publicationReason(item.name, item.reason);
		return route?.running === false ? { text: m.extaccess_reason_stopped() } : undefined;
	}

	type Target = { kind: 'port'; row: PortRow } | { kind: 'name'; name: string; address: string };

	let target = $state.raw<Target | null>(null);
</script>

{#snippet who(name: string)}
	{@const c = component(name)}
	{#if c.href}<a class="kv-link" href={c.href}>{c.title}</a>{:else}{c.title}{/if}
{/snippet}

{#if access.ports.error}
	<LoadError title={m.extaccess_ports_failed()} error={access.ports.error} onretry={() => access.ports.reload()} />
{/if}
{#if access.names.error}
	<LoadError title={m.extaccess_names_failed()} error={access.names.error} onretry={() => access.names.reload()} />
{:else if names?.error}
	<LoadError title={m.extaccess_router_failed()} error={unreadRouter(names.error)} onretry={() => access.names.reload()} />
{/if}

{#if loading}
	<LoadingSpinner />
{/if}

{#if names && listenSettled}
	<PanelAccess {names} {addresses} component={(name) => component(name).title} retry={access.retry} reload={() => access.names.reload()} />
{/if}

{#if empty}
	<div class="kv-plate empty">{m.extaccess_empty()}</div>
{/if}

{#if ports.length}
	<section class="kv-section">
		<h2 class="kv-title">{m.extaccess_ports_title()}</h2>
		<p class="kv-desc">{m.extaccess_ports_desc()}</p>
		<AccessTable columns={[m.extaccess_col_port(), m.extaccess_col_component(), m.extaccess_col_state(), '']}>
			{#each ports as row (`${row.proto}/${row.port}`)}
				<tr>
					<td><b>{row.port} {row.proto.toUpperCase()}</b></td>
					<td>{@render who(row.module)}</td>
					<td>
						<AccessStatus
							dot={PORT_STATES[row.state].dot}
							text={PORT_STATES[row.state].text()}
							reason={row.reason && portReason(row.reason)}
						/>
					</td>
					<td class="action">
						{#if row.state === 'applied'}
							<Button variant="link" onclick={() => (target = { kind: 'port', row })}>{m.extaccess_close()}</Button>
						{/if}
					</td>
				</tr>
			{/each}
		</AccessTable>
	</section>
{/if}

{#if rows.length}
	<section class="kv-section">
		<h2 class="kv-title">{m.extaccess_names_title()}</h2>
		{#if noDns}
			<AccessNotice title={m.extaccess_nodns_title()} text={m.extaccess_nodns_text()} />
		{:else}
			<p class="kv-desc">{m.extaccess_names_desc()}</p>
		{/if}
		<AccessTable columns={[m.common_address(), m.extaccess_col_component(), m.extaccess_col_state(), '']}>
			{#each rows as { item, route, key, host, path } (key)}
				<tr>
					<td><AccessAddress text={host + path} /></td>
					<td>
						{#if route}{@render who(route.module)}{:else}—{/if}
					</td>
					<NameCells
						state={item.state}
						stopped={route?.running === false}
						reason={why(item, route)}
						retry={access.retry}
						section="names"
						onDisconnect={() => (target = { kind: 'name', name: item.name, address: host })}
					/>
				</tr>
			{/each}
		</AccessTable>
		<RetryRefusal retry={access.retry} section="names" broken={items.some((i) => i.state !== 'applied')} />
	</section>
{/if}

{#if foreign.length}
	<section class="kv-section">
		<h2 class="kv-title">{m.extaccess_foreign_title()}</h2>
		<p class="kv-desc">{m.extaccess_foreign_desc()}</p>
		<AccessTable columns={[m.common_address(), m.extaccess_col_target(), m.extaccess_col_from()]}>
			{#each foreign as row (row.name)}
				<tr>
					<td><AccessAddress text={foreignHost(names!, row.name)} /></td>
					<td><AccessAddress text={upstreamAddress(row.upstream)} /></td>
					<td>{row.public ? m.extaccess_from_internet() : m.extaccess_from_home()}</td>
				</tr>
			{/each}
		</AccessTable>
	</section>
{/if}

{#if target?.kind === 'port'}
	{@const row = target.row}
	<DisconnectModal
		title={m.extaccess_close_title({ port: row.port })}
		message={m.extaccess_close_text({ component: component(row.module).title })}
		confirmLabel={m.extaccess_close_confirm()}
		send={() => closePort(row.proto, row.port)}
		reload={() => access.ports.reload()}
		onClose={() => (target = null)}
	/>
{:else if target}
	{@const { name, address } = target}
	<DisconnectModal
		title={m.extaccess_disconnect_title({ address })}
		message={m.extaccess_disconnect_text()}
		send={() => removePublication(name)}
		reload={() => access.names.reload()}
		onClose={() => (target = null)}
	/>
{/if}

<style>
	/* Ниже идут чужие имена со своим заголовком. */
	.empty {
		margin: 0 0 24px;
		padding: 26px 20px;
		border: 1px solid var(--color-border);
		text-align: center;
	}

	b {
		font-weight: 500;
		white-space: nowrap;
	}
</style>
