<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button, Dropdown, Toggle } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import type { ProtonServer, WarpApplyRequest, WarpTargetMode, WarpTunnelRef } from '$lib/types/warpscout';

	interface Props {
		servers: ProtonServer[];
		/** Туннель на ключе Proton, если уже создан: сервер меняется в нём. */
		tunnel: WarpTunnelRef | null;
		targets: WarpTunnelRef[];
		busy: boolean;
		/** Срок ключа истёк: ни один сервер его не примет. */
		expired: boolean;
		onapply: (req: WarpApplyRequest) => void;
	}

	let { servers, tunnel, targets, busy, expired, onapply }: Props = $props();

	let mode = $state<WarpTargetMode>('native');
	let viaKey = $state('');
	let autopilot = $state(true);

	const modeOptions: DropdownOption<WarpTargetMode>[] = [
		{ value: 'native', label: 'Native WG' },
		{ value: 'kernel', label: 'Kernel' },
	];

	// Каскад через WARP — только Native: внешний туннель WARP верхнего уровня.
	const viaOptions = $derived<DropdownOption[]>([
		{ value: '', label: m.proton_via_none() },
		...targets
			.filter((t) => t.isWarp && !t.protected && !t.viaIface && t.mode !== 'kernel')
			.map((t) => ({ value: `${t.mode}:${t.id}`, label: t.name })),
	]);

	function apply(srv: ProtonServer): void {
		if (tunnel) {
			onapply({ action: 'swap', provider: 'proton', endpoint: srv.endpoint, mode: tunnel.mode, targetId: tunnel.id, enableAutopilot: false });
			return;
		}
		const ix = viaKey.indexOf(':');
		const via = mode === 'native' && ix > 0 ? { viaMode: viaKey.slice(0, ix) as WarpTargetMode, viaId: viaKey.slice(ix + 1) } : {};
		onapply({ action: 'create', provider: 'proton', endpoint: srv.endpoint, mode, enableAutopilot: autopilot, ...via });
	}
</script>

{#if !tunnel}
	<div class="create-bar">
		<Dropdown label={m.proton_create_mode()} value={mode} options={modeOptions} onchange={(v) => (mode = v)} />
		{#if mode === 'native'}
			<Dropdown label={m.proton_create_via()} value={viaKey} options={viaOptions} onchange={(v) => (viaKey = v)} />
		{/if}
		<Toggle checked={autopilot} size="sm" label={m.proton_create_autopilot()} onchange={(v) => (autopilot = v)} />
	</div>
	<div class="field-hint">{m.proton_via_hint()}</div>
{:else}
	<div class="field-hint">{m.proton_tunnel_exists({ name: tunnel.name, endpoint: tunnel.endpoint || '—' })}</div>
{/if}

{#if expired}
	<div class="blocked-hint">{m.proton_servers_expired()}</div>
{/if}

<div class="proton-table-wrap">
	<table>
		<thead>
			<tr>
				<th>{m.proton_col_server()}</th>
				<th>{m.proton_col_country()}</th>
				<th class="num">{m.proton_col_load()}</th>
				<th class="num">{m.proton_col_ping()}</th>
				<th></th>
			</tr>
		</thead>
		<tbody>
			{#each servers as srv (srv.endpoint)}
				{@const current = tunnel?.endpoint === srv.endpoint}
				<tr class:current>
					<td><div>{srv.name}</div><div class="sub mono">{srv.endpoint}</div></td>
					<td>{srv.country}{srv.city ? ` · ${srv.city}` : ''}</td>
					<td class="num">{srv.load ? `${srv.load}%` : '—'}</td>
					<td class="num mono">{srv.pingMs ? `${srv.pingMs} ms` : '—'}</td>
					<td class="act">
						<Button size="sm" variant={current ? 'ghost' : 'secondary'} disabled={busy || expired || current} onclick={() => apply(srv)}>
							{current ? m.proton_current() : tunnel ? m.proton_switch() : m.proton_create()}
						</Button>
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
</div>

<style>
	.create-bar {
		display: flex;
		flex-wrap: wrap;
		gap: 0.6rem;
		align-items: flex-end;
	}
	.blocked-hint {
		font-size: 0.8rem;
		color: var(--color-error);
	}
	.proton-table-wrap {
		width: 100%;
		max-height: 24rem;
		overflow: auto;
		border: 1px solid var(--color-border);
		border-radius: 6px;
	}
	table {
		width: 100%;
		border-collapse: collapse;
		font-size: 0.8rem;
	}
	th,
	td {
		padding: 0.35rem 0.55rem;
		text-align: left;
		border-bottom: 1px solid var(--color-border);
	}
	th {
		position: sticky;
		top: 0;
		background: var(--color-bg-secondary);
		font-weight: 500;
		color: var(--color-text-secondary);
	}
	.num {
		text-align: right;
		white-space: nowrap;
	}
	.act {
		text-align: right;
	}
	.sub {
		font-size: 0.72rem;
		color: var(--color-text-secondary);
	}
	.mono {
		font-family: var(--font-mono);
	}
	tr.current {
		background: color-mix(in srgb, var(--color-accent) 8%, transparent);
	}
</style>
