<script lang="ts">
	import { m } from '$lib/i18n';
	import type { StaticRouteList, RoutingTunnel } from '$lib/types';
	import { routingTunnelLabel } from '$lib/utils/routingTunnelOptions';
	import { Modal, Button, Dropdown, type DropdownOption } from '$lib/components/ui';
	import { ServiceIcon } from '$lib/components/catalog';
	import { IconPickerModal } from '$lib/components/dnsroutes';
	import { formatIconUrlHint } from '$lib/utils/custom-icon';
	import { Upload } from 'lucide-svelte';

	interface Props {
		open: boolean;
		route: StaticRouteList | null;
		tunnels: RoutingTunnel[];
		saving: boolean;
		onsave: (data: { name: string; tunnelID: string; subnets: string[]; fallback: '' | 'reject'; iconUrl?: string }) => void;
		onclose: () => void;
	}

	let { open, route, tunnels: rawTunnels, saving, onsave, onclose }: Props = $props();
	let tunnels = $derived((rawTunnels ?? []).filter(t => t.available || t.type === 'wan'));

	// Form state
	let name = $state('');
	let tunnelID = $state('');
	let fallback = $state<'' | 'reject'>('');
	let subnetsText = $state('');
	let iconUrl = $state<string | undefined>(undefined);
	let iconPickerOpen = $state(false);
	let isInitialized = $state(false);
	let attempted = $state(false);

	// Snapshot initial state for isDirty detection
	let initialName = $state('');
	let initialTunnelID = $state('');
	let initialFallback = $state<'' | 'reject'>('');
	let initialSubnetsText = $state('');
	let initialIconUrl = $state<string | undefined>(undefined);

	// Reset form when modal opens (only once per open, not on every poll tick)
	$effect(() => {
		if (open) {
			if (!isInitialized) {
				attempted = false;
				if (route) {
					name = route.name;
					tunnelID = route.tunnelID;
					fallback = route.fallback || '';
					subnetsText = (route.subnets ?? []).join('\n');
					iconUrl = route.iconUrl;
					// Capture snapshot for isDirty
					initialName = route.name;
					initialTunnelID = route.tunnelID;
					initialFallback = route.fallback || '';
					initialSubnetsText = subnetsText;
					initialIconUrl = route.iconUrl;
				} else {
					name = '';
					tunnelID = tunnels.length > 0 ? tunnels[0].id : '';
					fallback = '';
					subnetsText = '';
					iconUrl = undefined;
					// Capture snapshot for isDirty (create mode defaults)
					initialName = '';
					initialTunnelID = tunnelID;
					initialFallback = '';
					initialSubnetsText = '';
					initialIconUrl = undefined;
				}
				isInitialized = true;
			}
		} else {
			isInitialized = false;
		}
	});

	// Computed
	let isEdit = $derived(route !== null);
	let title = $derived(isEdit ? m.routing_ip_edit_title({ name: route?.name ?? '' }) : m.routing_ip_new_title());

	let parsedSubnets = $derived(
		subnetsText
			.split('\n')
			.map(s => s.trim())
			.filter(s => s !== '')
	);

	let canSave = $derived(name.trim() !== '' && tunnelID !== '' && parsedSubnets.length > 0);

	let nameError = $derived(attempted && name.trim() === '');
	let tunnelError = $derived(attempted && tunnelID === '');
	let subnetError = $derived(attempted && parsedSubnets.length === 0);

	// isDirty: compare with snapshot (edit mode) or defaults (create mode)
	let isDirty = $derived(
		name !== initialName ||
		tunnelID !== initialTunnelID ||
		fallback !== initialFallback ||
		subnetsText !== initialSubnetsText ||
		iconUrl !== initialIconUrl
	);

	let userTunnels = $derived(tunnels.filter(t => t.type === 'managed'));
	let systemTunnels = $derived(tunnels.filter(t => t.type === 'system'));
	let wanInterfaces = $derived(tunnels.filter(t => t.type === 'wan'));

	// OS4 kernel tunnels (awgmX) don't support kill switch — interface destruction
	// removes routes, so "reject" fallback has no effect.
	let isOS4Kernel = $derived(tunnelID.startsWith('awgm'));

	// Reset fallback to bypass when switching to OS4 kernel tunnel
	$effect(() => {
		if (isOS4Kernel && fallback === 'reject') {
			fallback = '';
		}
	});

	// .bat file import
	let batInput: HTMLInputElement | undefined = $state(undefined);

	function handleBatImport() {
		batInput?.click();
	}

	async function handleBatFile(e: Event) {
		const input = e.target as HTMLInputElement;
		const file = input.files?.[0];
		if (!file) return;
		try {
			const text = await file.text();
			const lines = text.split('\n');
			const subnets: string[] = [];
			for (const line of lines) {
				const trimmed = line.trim();
				// Match "route add X.X.X.X mask Y.Y.Y.Y GW [metric N] [!comment]"
				const routeMatch = trimmed.match(/route\s+add\s+(\d+\.\d+\.\d+\.\d+)\s+mask\s+(\d+\.\d+\.\d+\.\d+)\s+\S+(?:\s+metric\s+\d+)?\s*(!.+)?/i);
				if (routeMatch) {
					const cidr = maskToCidr(routeMatch[1], routeMatch[2]);
					if (cidr) {
						const comment = routeMatch[3] ? routeMatch[3].substring(1).trim() : '';
						subnets.push(comment ? `${cidr} !${comment}` : cidr);
					}
					continue;
				}
				// Also accept "CIDR [!comment]" lines
				const cidrMatch = trimmed.match(/^(\d+\.\d+\.\d+\.\d+\/\d+)(?:\s+(!.+))?$/);
				if (cidrMatch) {
					const comment = cidrMatch[2] ? cidrMatch[2].substring(1).trim() : '';
					subnets.push(comment ? `${cidrMatch[1]} !${comment}` : cidrMatch[1]);
				}
			}
			if (subnets.length > 0) {
				const existing = subnetsText.trim();
				subnetsText = existing ? existing + '\n' + subnets.join('\n') : subnets.join('\n');
			}
		} catch {
			// silently ignore read errors
		}
		input.value = '';
	}

	function maskToCidr(ip: string, mask: string): string | null {
		const parts = mask.split('.').map(Number);
		let bits = 0;
		for (const p of parts) {
			let v = p;
			while (v > 0) {
				bits += v & 1;
				v >>= 1;
			}
		}
		if (bits === 0 || bits > 32) return null;
		return `${ip}/${bits}`;
	}

	function handleSave() {
		attempted = true;
		if (!canSave) {
			// TODO Phase 1: restore shake animation feedback on invalid submit
			return;
		}
		onsave({
			name: name.trim(),
			tunnelID,
			subnets: parsedSubnets,
			fallback,
			iconUrl: iconUrl || undefined,
		});
	}
</script>

<Modal {open} {title} size="lg" onclose={onclose} hasUnsavedChanges={() => isDirty}>
	<!-- Name -->
	<div class="form-group" class:field-error={nameError}>
		<!-- svelte-ignore a11y_label_has_associated_control -->
		<label class="field-label">{m.routing_ip_name()}</label>
		<input
			class="field-input"
			type="text"
			placeholder={m.routing_ip_name_placeholder()}
			value={name}
			oninput={(e) => { name = (e.target as HTMLInputElement).value; }}
		/>
		<div class="error-text" class:visible={nameError}>{m.routing_ip_name_required()}</div>
	</div>

	<!-- Icon -->
	<div class="form-group">
		<!-- svelte-ignore a11y_label_has_associated_control -->
		<label class="field-label">{m.routing_ip_icon()}</label>
		<div class="icon-row">
			<ServiceIcon {iconUrl} name={name || 'rule'} size={36} />
			<div class="icon-meta">
				{#if iconUrl}
					<div class="icon-src">{m.routing_ip_icon_custom()}</div>
					<div class="icon-hint" title={iconUrl}>{formatIconUrlHint(iconUrl)}</div>
				{:else}
					<div class="icon-src">{m.routing_ip_icon_auto()}</div>
					<div class="icon-hint">
						{name ? m.routing_ip_icon_auto_for({ name }) : m.routing_ip_icon_auto_empty()}
					</div>
				{/if}
			</div>
			<Button variant="ghost" size="sm" onclick={() => (iconPickerOpen = true)}>
				{iconUrl ? m.routing_ip_card_change_icon() : m.routing_ip_icon_choose()}
			</Button>
		</div>
	</div>

	<!-- Tunnel -->
	{@const tunnelOpts: DropdownOption[] = [
		...userTunnels.map((t) => ({ value: t.id, label: t.name, group: m.routing_group_user() })),
		...systemTunnels.map((t) => ({ value: t.id, label: routingTunnelLabel(t), group: m.routing_group_system() })),
		...wanInterfaces.map((t) => ({ value: t.id, label: t.name, group: 'WAN' })),
	]}
	<div class="form-group" class:field-error={tunnelError}>
		<Dropdown
			label={m.routing_ip_tunnel()}
			value={tunnelID}
			options={tunnelOpts}
			onchange={(v) => (tunnelID = v)}
			error={tunnelError ? m.routing_ip_tunnel_required() : undefined}
			fullWidth
		/>
	</div>

	<!-- Fallback -->
	{@const fallbackOpts: DropdownOption<'' | 'reject'>[] = [
		{ value: '', label: m.routing_ip_fallback_bypass() },
		...(!isOS4Kernel ? [{ value: 'reject' as const, label: m.routing_ip_fallback_kill() }] : []),
	]}
	<div class="form-group">
		<Dropdown
			label={m.routing_ip_fallback_label()}
			value={fallback}
			options={fallbackOpts}
			onchange={(v) => (fallback = v)}
			fullWidth
		/>
	</div>

	<!-- Subnets -->
	<div class="form-section" class:field-error={subnetError}>
		<div class="section-header">
			<div class="section-title">{m.routing_ip_subnets_title()}</div>
			<button class="btn-bat-import" onclick={handleBatImport}>
				<Upload size={12} aria-hidden="true" />
				{m.routing_ip_from_bat()}
			</button>
			<input
				bind:this={batInput}
				type="file"
				accept=".bat,.txt"
				onchange={handleBatFile}
				class="hidden-input"
			/>
		</div>
		<textarea
			class="field-textarea"
			placeholder="10.0.0.0/8&#10;192.168.1.0/24&#10;172.16.0.0/12"
			value={subnetsText}
			oninput={(e) => { subnetsText = (e.target as HTMLTextAreaElement).value; }}
			rows="8"
		></textarea>
		{#if parsedSubnets.length > 0}
			<span class="subnet-count">{m.routing_subnets_count({ count: parsedSubnets.length })}</span>
		{/if}
		<div class="error-text" class:visible={subnetError}>{m.routing_ip_subnets_required()}</div>
	</div>

	{#snippet actions()}
		<Button variant="secondary" onclick={onclose}>{m.common_cancel()}</Button>
		<!-- TODO Phase 1: shake animation on save when invalid (was class:shake={shaking}) -->
		<Button variant="primary" onclick={handleSave} loading={saving}>
			{m.common_save()}
		</Button>
	{/snippet}
</Modal>

<IconPickerModal
	open={iconPickerOpen}
	{iconUrl}
	ruleName={name}
	onclose={() => (iconPickerOpen = false)}
	onapply={(newUrl) => {
		iconUrl = newUrl ?? undefined;
		iconPickerOpen = false;
	}}
/>

<style>
	.form-group {
		margin-bottom: 1rem;
	}

	.form-section {
		margin-bottom: 1.25rem;
	}

	.section-header {
		display: flex;
		align-items: center;
		gap: 0.75rem;
		margin-bottom: 0.5rem;
		padding-bottom: 0.375rem;
		border-bottom: 1px solid var(--color-border);
	}

	.section-title {
		font-size: 0.75rem;
		font-weight: 600;
		color: var(--color-text-muted);
		text-transform: uppercase;
		letter-spacing: 0.05em;
	}

	.btn-bat-import {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		margin-left: auto;
		background: var(--color-bg-tertiary);
		border: 1px solid var(--color-border);
		color: var(--color-text-secondary);
		font-size: 0.6875rem;
		cursor: pointer;
		padding: 3px 10px;
		border-radius: var(--radius-sm);
		transition: border-color var(--t-fast) ease, color var(--t-fast) ease;
	}

	@media (max-width: 640px) {
		.section-header {
			display: grid;
			grid-template-columns: minmax(0, 1fr);
			align-items: stretch;
		}

		.btn-bat-import {
			width: 50%;
			min-height: 2.25rem;
			margin-left: auto;
			justify-content: flex-start;
			padding-inline: 0.75rem;
			gap: 0.5rem;
		}
	}

	.btn-bat-import:hover {
		border-color: var(--color-accent);
		color: var(--color-text-primary);
	}

	.hidden-input {
		display: none;
	}

	.subnet-count {
		display: block;
		font-size: 0.6875rem;
		color: var(--color-text-muted);
		margin-top: 0.25rem;
	}

	.field-error :global(.field-input),
	.field-error :global(.field-select),
	.field-error :global(.field-textarea) {
		border-color: var(--color-error);
		box-shadow: 0 0 0 2px var(--color-error-tint);
	}

</style>
