<script lang="ts">
	import { m, uiText, type UiText } from '$lib/i18n';
	import { Button, Dropdown, Toggle, type DropdownOption } from '$lib/components/ui';
	import SingboxSettingsModal from './SingboxSettingsModal.svelte';
	import { api } from '$lib/api/client';
	import type { AWGOutboundInput, AWGOutboundInterface, AWGTagInfo } from '$lib/types';

	interface Props {
		/** Правимый outbound; нет — создание. */
		outbound?: AWGTagInfo;
		onClose: () => void;
		onSave: (o: AWGOutboundInput) => Promise<void> | void;
	}
	let { outbound, onClose, onSave }: Props = $props();

	// svelte-ignore state_referenced_locally
	const initial = { tag: outbound?.tag ?? '', iface: outbound?.iface ?? '', dns: outbound?.dnsViaInterface ?? false };
	let tag = $state(initial.tag);
	let bindInterface = $state(initial.iface);
	let dnsViaInterface = $state(initial.dns);

	let ifaces = $state<AWGOutboundInterface[]>([]);
	let ifacesLoading = $state(true);
	$effect(() => {
		api.getAWGOutboundInterfaces()
			.then((l) => { ifaces = l; })
			.catch(() => { ifaces = []; })
			.finally(() => { ifacesLoading = false; });
	});

	const ifaceOptions = $derived.by<DropdownOption[]>(() => {
		const opts: DropdownOption[] = ifaces.map((i) => ({
			value: i.name,
			label: i.up ? `${i.label} (${i.name})` : `${i.label} (${i.name}) — ${m.sb_router_awg_outbound_iface_absent()}`,
		}));
		// Своя привязка, которой нет в каталоге (туннель пропал из NDMS), —
		// остаётся выбранной, а не пустым полем.
		if (bindInterface && !ifacesLoading && !ifaces.some((i) => i.name === bindInterface)) {
			opts.push({ value: bindInterface, label: bindInterface });
		}
		return opts;
	});

	const isDirty = $derived(
		tag !== initial.tag || bindInterface !== initial.iface || dnsViaInterface !== initial.dns,
	);

	let busy = $state(false);
	let error = $state<UiText>('');

	async function save(): Promise<void> {
		if (!tag.trim()) {
			error = () => m.routing_singbox_outbound_err_tag();
			return;
		}
		if (!bindInterface) {
			error = () => m.sb_router_awg_outbound_err_iface();
			return;
		}
		busy = true;
		error = '';
		try {
			await onSave({ tag: tag.trim(), bind_interface: bindInterface, dns_via_interface: dnsViaInterface });
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
		} finally {
			busy = false;
		}
	}
</script>

<SingboxSettingsModal
	title={outbound ? m.sb_router_awg_outbound_edit_title() : m.sb_router_awg_outbound_new_title()}
	{onClose}
	size="md"
	hasUnsavedChanges={() => isDirty}
>
	<div class="form">
		<label class="field">
			<div class="lbl">{m.sb_router_awg_outbound_tag()}</div>
			<input bind:value={tag} placeholder="awg-nl" />
		</label>

		<div class="field">
			<div class="lbl">{m.sb_router_awg_outbound_iface()}</div>
			<Dropdown
				bind:value={bindInterface}
				options={ifaceOptions}
				placeholder={ifacesLoading
					? m.routing_singbox_outbound_loading_ifaces()
					: ifaceOptions.length === 0
						? m.routing_singbox_outbound_no_ifaces()
						: m.routing_singbox_outbound_choose_iface()}
				disabled={ifacesLoading || ifaceOptions.length === 0}
				fullWidth
			/>
		</div>

		<Toggle
			checked={dnsViaInterface}
			onchange={(v) => (dnsViaInterface = v)}
			label={m.routing_singbox_outbound_dns_via_iface()}
			hint={m.routing_singbox_outbound_dns_via_iface_hint()}
		/>

		{#if error}<div class="error">{uiText(error)}</div>{/if}
	</div>

	{#snippet actions()}
		<Button variant="ghost" size="md" onclick={onClose} type="button">{m.common_cancel()}</Button>
		<Button variant="primary" size="md" onclick={save} disabled={busy} loading={busy} type="button">
			{m.common_save()}
		</Button>
	{/snippet}
</SingboxSettingsModal>
