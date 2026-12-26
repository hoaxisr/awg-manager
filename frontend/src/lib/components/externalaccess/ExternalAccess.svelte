<!-- Что компоненты открыли наружу: порты, имена KeenDNS и чужие имена роутера. -->
<script lang="ts">
	import { closePort, removePublication, type PortRow, type PublicationRow } from '$lib/api/externalAccess';
	import { locale, m } from '$lib/i18n';
	import { LoadError, LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Button, Modal, StatusDot, type StatusDotVariant } from '$lib/components/ui';
	import { Request } from '$lib/components/updates/request.svelte';
	import { modules } from '$lib/stores/modules';
	import { portReason, publicationReason } from './reasons';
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
	const foreign = $derived(read && !noDns ? names!.foreign : []);
	const empty = $derived(access.ports.data?.length === 0 && read && items.length === 0);
	const loading = $derived((!access.ports.data && !access.ports.error) || (!names && !access.names.error));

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
				works: item.state === 'applied' && route?.running !== false,
			})),
		),
	);

	function why(item: PublicationRow, route: Route): string | undefined {
		// Об имени KeenDNS говорит плашка над таблицей.
		if (noDns) return undefined;
		if (item.reason) return publicationReason(item.name, item.reason);
		return route?.running === false ? m.extaccess_reason_stopped() : undefined;
	}

	/** Адрес переносится по точкам и перед путём. */
	const pieces = (address: string) => address.split(/(?<=\.)|(?=\/)/);

	type Target = { kind: 'port'; row: PortRow } | { kind: 'name'; name: string; address: string };

	let target = $state.raw<Target | null>(null);
	let request = $state.raw(new Request());

	function ask(t: Target): void {
		request = new Request();
		target = t;
	}

	function cancel(): void {
		if (!request.busy) target = null;
	}

	async function confirm(t: Target): Promise<void> {
		const list = t.kind === 'port' ? access.ports : access.names;
		const done = await request.run(() =>
			t.kind === 'port' ? closePort(t.row.proto, t.row.port) : removePublication(t.name),
		);
		// И после отказа: список мог измениться без нас.
		await list.reload();
		if (done && target === t) target = null;
	}
</script>

{#snippet who(name: string)}
	{@const c = component(name)}
	{#if c.href}<a class="kv-link" href={c.href}>{c.title}</a>{:else}{c.title}{/if}
{/snippet}

{#snippet address(text: string)}
	<span class="address">{#each pieces(text) as piece, i (i)}{#if i}<wbr />{/if}{piece}{/each}</span>
{/snippet}

{#snippet status(dot: StatusDotVariant, text: string, reason: string | undefined)}
	<span class="status"><StatusDot variant={dot} />{text}</span>
	{#if reason}<span class="reason">{reason}</span>{/if}
{/snippet}

{#if access.ports.error}
	<LoadError title={m.extaccess_ports_failed()} error={access.ports.error} onretry={() => access.ports.reload()} />
{/if}
{#if access.names.error}
	<LoadError title={m.extaccess_names_failed()} error={access.names.error} onretry={() => access.names.reload()} />
{:else if names?.error}
	<LoadError title={m.extaccess_router_failed()} error={names.error} onretry={() => access.names.reload()} />
{/if}

{#if loading}
	<LoadingSpinner />
{/if}

{#if empty}
	<div class="kv-plate empty">{m.extaccess_empty()}</div>
{/if}

{#if ports.length}
	<section class="kv-section">
		<h2 class="kv-title">{m.extaccess_ports_title()}</h2>
		<p class="kv-desc">{m.extaccess_ports_desc()}</p>
		<table class="kv-table access">
			<thead>
				<tr>
					<th>{m.extaccess_col_port()}</th>
					<th>{m.extaccess_col_component()}</th>
					<th>{m.extaccess_col_state()}</th>
					<th></th>
				</tr>
			</thead>
			<tbody>
				{#each ports as row (`${row.proto}/${row.port}`)}
					<tr>
						<td><b>{row.port} {row.proto.toUpperCase()}</b></td>
						<td>{@render who(row.module)}</td>
						<td>
							{@render status(
								PORT_STATES[row.state].dot,
								PORT_STATES[row.state].text(),
								row.reason && portReason(row.reason),
							)}
						</td>
						<td class="action">
							{#if row.state === 'applied'}
								<button type="button" class="kv-link" onclick={() => ask({ kind: 'port', row })}>{m.extaccess_close()}</button>
							{/if}
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</section>
{/if}

{#if rows.length}
	<section class="kv-section">
		<h2 class="kv-title">{m.extaccess_names_title()}</h2>
		{#if noDns}
			<div class="nodns">
				{m.extaccess_nodns_title()}
				<span>{m.extaccess_nodns_text()}</span>
			</div>
		{:else}
			<p class="kv-desc">{m.extaccess_names_desc()}</p>
		{/if}
		<table class="kv-table access">
			<thead>
				<tr>
					<th>{m.extaccess_col_address()}</th>
					<th>{m.extaccess_col_component()}</th>
					<th>{m.extaccess_col_state()}</th>
					<th></th>
				</tr>
			</thead>
			<tbody>
				{#each rows as { item, route, key, host, path, works } (key)}
					<tr>
						<td>{@render address(host + path)}</td>
						<td>
							{#if route}{@render who(route.module)}{:else}—{/if}
						</td>
						<td>
							{@render status(
								works ? 'success' : 'error',
								works ? m.extaccess_works() : m.extaccess_broken(),
								why(item, route),
							)}
						</td>
						<td class="action">
							<button type="button" class="kv-link" onclick={() => ask({ kind: 'name', name: item.name, address: host })}
								>{m.extaccess_disconnect()}</button
							>
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</section>
{/if}

{#if foreign.length}
	<section class="kv-section">
		<h2 class="kv-title">{m.extaccess_foreign_title()}</h2>
		<p class="kv-desc">{m.extaccess_foreign_desc()}</p>
		<table class="kv-table access">
			<thead>
				<tr>
					<th>{m.extaccess_col_address()}</th>
					<th>{m.extaccess_col_target()}</th>
				</tr>
			</thead>
			<tbody>
				{#each foreign as row (row.name)}
					<tr>
						<td>{@render address(`${row.name}.${names!.keendns.name}`)}</td>
						<td class="address">{row.upstream.replace(/^http:\/\//, '')}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</section>
{/if}

{#if target}
	{@const t = target}
	<Modal
		open
		size="sm"
		title={t.kind === 'port'
			? m.extaccess_close_title({ port: t.row.port })
			: m.extaccess_disconnect_title({ address: t.address })}
		onclose={cancel}
	>
		<p class="confirm">
			{t.kind === 'port'
				? m.extaccess_close_text({ component: component(t.row.module).title })
				: m.extaccess_disconnect_text()}
		</p>
		<SaveError title={m.failure_not_done()} error={request.error} />
		{#snippet actions()}
			<Button variant="primary" size="md" loading={request.busy} onclick={() => void confirm(t)}>
				{t.kind === 'port' ? m.extaccess_close_confirm() : m.extaccess_disconnect()}
			</Button>
			<Button variant="secondary" size="md" disabled={request.busy} onclick={cancel}>{m.common_cancel()}</Button>
		{/snippet}
	</Modal>
{/if}

<style>
	/* Ниже идут чужие имена со своим заголовком. */
	.empty {
		margin: 0 0 24px;
		padding: 26px 20px;
		border: 1px solid var(--color-border);
		text-align: center;
	}

	.access td {
		vertical-align: top;
	}

	.access .action {
		text-align: right;
		white-space: nowrap;
	}

	.access b {
		font-weight: 500;
		white-space: nowrap;
	}

	.address {
		overflow-wrap: anywhere;
	}

	.status {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		white-space: nowrap;
	}

	.reason {
		display: block;
		max-width: 340px;
		margin-top: 2px;
		font-size: 13px;
		color: var(--color-text-muted);
		overflow-wrap: anywhere;
	}

	.nodns {
		margin-top: 14px;
		padding: 12px 14px;
		border: 1px solid var(--ndwu-color-yellow-15);
		border-radius: var(--radius-sm);
		background: var(--ndwu-color-yellow-10);
		font-size: 14px;
	}

	.nodns span {
		display: block;
		margin-top: 2px;
		color: var(--color-text-secondary);
	}

	.confirm {
		margin: 0;
		line-height: 1.4;
	}

	/* Та же граница, на которой .kv-table складывается в блоки. */
	@media (max-width: 760px) {
		.access tbody tr {
			grid-template-columns: minmax(0, 1fr);
		}

		.access .action {
			text-align: left;
		}

		.access td:empty {
			display: none;
		}

		.reason {
			max-width: none;
		}
	}
</style>
