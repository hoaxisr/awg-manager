<script lang="ts">
	import { ShieldCheck, Trash2, TriangleAlert } from 'lucide-svelte';
	import type { ExternalTunnel } from '$lib/types';
	import { formatBytes } from '$lib/utils/format';
	import { Badge, Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import TunnelTitleRow from '$lib/components/tunnels/TunnelTitleRow.svelte';
	import { externalActive, externalStatusLabel, externalStatusVariant } from '$lib/components/tunnels/tunnelPageSelectors';

	interface Props {
		tunnel: ExternalTunnel;
		view?: 'cards' | 'compact' | 'list';
		onadopt?: (interfaceName: string) => void;
		ondelete?: (interfaceName: string) => void;
		onunmark?: (interfaceName: string) => void;
	}

	let { tunnel, view = 'cards', onadopt, ondelete, onunmark }: Props = $props();

	let isListCard = $derived(view === 'list');
	let active = $derived(externalActive(tunnel));
	let statusLabel = $derived(externalStatusLabel(tunnel));
	let statusDot = $derived({ variant: externalStatusVariant(tunnel), pulse: false, label: statusLabel });

	// Принять можно только то, поверх чего работает туннель. Без него принимать
	// нечего: интерфейс есть, конфигурации нет. Отмеченный «сторонним» сервер
	// не примет (ErrAdoptForeign).
	let canAdopt = $derived(tunnel.isAWG && !tunnel.foreign);
	// Удалять предлагаем только то, что сервер примет: за номером может стоять
	// владелец, которого список туннелей не видит. Отмеченный «сторонним»
	// принадлежит другой программе — его не удаляем, даже если сервер позволил бы.
	let canDelete = $derived(tunnel.removable === true && !tunnel.foreign);
	// Подпись о составе: «только устройство» — интерфейс, поднятый мимо NDMS.
	let kindLabel = $derived(
		tunnel.isAWG
			? m.tunnels_external_kind_wg()
			: tunnel.ndmsRecord && !tunnel.kernelDevice
				? m.tunnels_external_kind_ndms_only()
				: !tunnel.ndmsRecord && tunnel.kernelDevice
					? m.tunnels_external_kind_device_only()
					: m.tunnels_external_kind_interface(),
	);

	function handleAdopt(): void {
		onadopt?.(tunnel.interfaceName);
	}

	function handleDelete(): void {
		ondelete?.(tunnel.interfaceName);
	}

	function handleUnmark(): void {
		onunmark?.(tunnel.interfaceName);
	}
</script>

<div
	class="card ext-card flex flex-col gap-4"
	class:view-compact={view === 'compact'}
	class:view-list={isListCard}
>
	{#if isListCard}
		<div class="header header-dense">
			<div class="header-dense-body">
				<TunnelTitleRow
					title={tunnel.interfaceName}
					dotVariant={statusDot.variant}
					dotPulse={statusDot.pulse}
					dotLabel={statusDot.label}
					dense
				/>
				<div class="meta-tags-dense">
					<span class="iface-chip-dense">{kindLabel}</span>
					{#if tunnel.foreign}<Badge variant="accent" size="sm">{m.tunnels_external_foreign()}</Badge>{/if}
					{#if tunnel.description}
						<span class="iface-chip-dense descr-chip">{m.tunnels_external_description_quoted({ description: tunnel.description })}</span>
					{/if}
					<span class="version-badge badge-external">{m.tunnels_external_badge()}</span>
				</div>
				{#if tunnel.conflictsWith}
					<div class="conflict-note">
						<TriangleAlert size={14} aria-hidden="true" />
						{m.tunnels_external_conflict({ name: tunnel.conflictsWith })}
					</div>
				{/if}
			</div>
		</div>
		<div class="actions">
			{#if canAdopt}
				<Button variant="primary" onclick={handleAdopt}>
					{#snippet iconBefore()}
						<ShieldCheck size={16} aria-hidden="true" />
					{/snippet}
					{m.tunnels_external_adopt()}
				</Button>
			{/if}
			{#if tunnel.foreign}
				<Button
					variant="ghost"
					size="sm"
					title={m.tunnels_external_unmark_title({ name: tunnel.interfaceName })}
					onclick={handleUnmark}
				>
					{m.tunnels_external_unmark()}
				</Button>
			{/if}
			{#if canDelete}
				<Button variant="outline-danger" onclick={handleDelete}>
					{#snippet iconBefore()}
						<Trash2 size={16} aria-hidden="true" />
					{/snippet}
					{m.common_delete()}
				</Button>
			{/if}
		</div>
	{:else}
		<div class="header flex justify-between items-start gap-3">
			<div class="flex flex-col gap-1 min-w-0">
				<h3 class="tunnel-name">{tunnel.interfaceName}</h3>
				<div class="flex items-center gap-2 flex-wrap">
					<span class="iface-name">{kindLabel}</span>
					{#if tunnel.foreign}<Badge variant="accent" size="sm">{m.tunnels_external_foreign()}</Badge>{/if}
					{#if tunnel.description}
						<span class="iface-name descr-chip">{m.tunnels_external_description_quoted({ description: tunnel.description })}</span>
					{/if}
					<span class="version-badge badge-external">{m.tunnels_external_badge()}</span>
				</div>
			</div>
			<div class="shrink-0">
				{#if active}
					<span class="status-badge status-active">
						<span class="led-dot"></span>
						{statusLabel}
					</span>
				{:else}
					<span class="status-badge status-inactive">
						<span class="led-dot"></span>
						{m.tunnels_status_inactive()}
					</span>
				{/if}
			</div>
		</div>

		{#if tunnel.conflictsWith}
			<div class="conflict-note">
				<TriangleAlert size={14} aria-hidden="true" />
				{m.tunnels_external_conflict_addr({ address: tunnel.addresses?.[0] ?? '', name: tunnel.conflictsWith })}
			</div>
		{/if}

		<div class="details">
			{#if tunnel.addresses?.length}
				<div class="flex flex-col gap-0.5 min-w-0">
					<span class="detail-label">{m.tunnels_external_address()}</span>
					<span class="detail-value">{tunnel.addresses.join(', ')}</span>
				</div>
			{/if}
			{#if tunnel.endpoint}
				<div class="flex flex-col gap-0.5 min-w-0">
					<span class="detail-label">Endpoint</span>
					<span class="detail-value">{tunnel.endpoint}</span>
				</div>
			{/if}
			{#if tunnel.lastHandshake}
				<div class="flex flex-col gap-0.5 min-w-0">
					<span class="detail-label">Handshake</span>
					<span class="detail-value">{tunnel.lastHandshake}</span>
				</div>
			{/if}
			<div class="flex gap-6">
				<div class="flex flex-col gap-0.5 min-w-0">
					<span class="detail-label">RX</span>
					<span class="detail-value">{formatBytes(tunnel.rxBytes)}</span>
				</div>
				<div class="flex flex-col gap-0.5 min-w-0">
					<span class="detail-label">TX</span>
					<span class="detail-value">{formatBytes(tunnel.txBytes)}</span>
				</div>
			</div>
		</div>

		<div class="actions-wrapper">
			{#if canAdopt}
				<Button variant="primary" onclick={handleAdopt}>
					{#snippet iconBefore()}
						<ShieldCheck size={16} aria-hidden="true" />
					{/snippet}
					{m.tunnels_external_adopt()}
				</Button>
			{/if}
			{#if tunnel.foreign}
				<Button
					variant="ghost"
					size="sm"
					title={m.tunnels_external_unmark_title({ name: tunnel.interfaceName })}
					onclick={handleUnmark}
				>
					{m.tunnels_external_unmark()}
				</Button>
			{/if}
			{#if canDelete}
				<Button variant="outline-danger" onclick={handleDelete}>
					{#snippet iconBefore()}
						<Trash2 size={16} aria-hidden="true" />
					{/snippet}
					{m.common_delete()}
				</Button>
			{/if}
		</div>
	{/if}
</div>

<style>
	.conflict-note {
		display: flex;
		align-items: center;
		gap: 6px;
		font-size: 12px;
		color: var(--color-warning, #e0af68);
	}

	.descr-chip {
		color: var(--text-secondary);
	}

	.ext-card {
		border: 1px dashed color-mix(in srgb, var(--warning, #f59e0b) 40%, transparent);
	}

	.ext-card.view-compact {
		gap: 8px;
		padding: 10px 12px;
	}

	.ext-card.view-list .actions {
		display: flex;
		width: 100%;
	}

	.ext-card.view-list .actions {
		gap: 8px;
		flex-wrap: wrap;
	}

	.ext-card.view-list .actions :global(.btn) {
		flex: 1 1 auto;
		justify-content: center;
	}

	@media (min-width: 860px) {
		.ext-card.view-list .actions {
			width: auto;
			flex-wrap: nowrap;
		}

		.ext-card.view-list .actions :global(.btn) {
			flex: 0 0 auto;
		}
	}

	.header.header-dense {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		align-items: flex-start;
		gap: 6px;
	}

	.header-dense-body {
		display: flex;
		flex-direction: column;
		gap: 1px;
		min-width: 0;
	}

	.meta-tags-dense {
		display: flex;
		flex-wrap: wrap;
		margin-top: 4px;
		align-items: center;
		gap: 3px;
		min-width: 0;
	}

	.iface-chip-dense {
		display: inline-block;
		min-width: 0;
		font-size: 9px;
		font-weight: 500;
		font-family: var(--font-mono, monospace);
		line-height: 1.3;
		padding: 1px 5px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--color-border);
		background: var(--color-bg-tertiary);
		color: var(--text-muted);
	}

	.tunnel-name {
		font-size: 1rem;
		font-weight: 600;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.ext-card.view-compact .tunnel-name {
		font-size: 0.95rem;
	}

	.iface-name {
		font-size: 12px;
		font-family: var(--font-mono, monospace);
		color: var(--text-muted);
	}

	.version-badge {
		display: inline-flex;
		align-items: center;
		padding: 2px 8px;
		font-size: 11px;
		font-weight: 500;
		border-radius: 10px;
	}

	.badge-external {
		background: rgba(245, 158, 11, 0.15);
		color: var(--warning, #f59e0b);
	}

	.status-badge {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		padding: 2px 10px;
		font-size: 12px;
		font-weight: 500;
		border-radius: 10px;
	}

	.status-active {
		background: rgba(16, 185, 129, 0.15);
		color: var(--success, #10b981);
	}

	.status-inactive {
		background: rgba(148, 163, 184, 0.15);
		color: var(--text-muted);
	}

	.led-dot {
		width: 6px;
		height: 6px;
		border-radius: 50%;
		background: currentColor;
		flex-shrink: 0;
	}

	.details {
		display: flex;
		flex-direction: column;
		gap: 12px;
		padding-top: 12px;
		border-top: 1px solid var(--border);
	}

	.ext-card.view-compact .details {
		gap: 10px;
		padding-top: 10px;
	}

	.detail-label {
		font-size: 11px;
		text-transform: uppercase;
		letter-spacing: 0.05em;
		color: var(--text-muted);
	}

	.detail-value {
		font-size: 13px;
		font-family: var(--font-mono, monospace);
		color: var(--text-secondary);
	}

	.actions-wrapper {
		display: flex;
		gap: 8px;
		flex-wrap: wrap;
		/* Card stretched by its grid row: keep the buttons at the bottom edge,
		   in line with the neighbours, instead of floating mid-card. */
		margin-top: auto;
		padding-top: 12px;
		border-top: 1px solid var(--border);
	}

	@media (max-width: 720px) {
		.actions-wrapper :global(.btn) {
			width: 100%;
		}
	}
</style>
