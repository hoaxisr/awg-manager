<!-- Имя, по которому панель откроется из интернета. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { openPanel } from '$lib/api/externalAccess';
	import { SaveError } from '$lib/components/layout';
	import { Button, Input, Modal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { isDnsLabel } from '$lib/utils/dnsLabel';
	import { AccessRequest } from './accessRequest.svelte';

	interface Props {
		/** Имя роутера в KeenDNS; нет, пока роутер не прочитан. */
		domain?: string;
		/** Название компонента по имени. */
		component: (name: string) => string;
		reload: () => Promise<void>;
		onClose: () => void;
	}

	let { domain, component, reload, onClose }: Props = $props();

	let typed = $state('awgm');
	const request = new AccessRequest(() => reload(), () => onClose());
	const name = $derived(typed.trim().toLowerCase());
	const valid = $derived(isDnsLabel(name));

	/** Отказ, который исправляют другим именем. */
	const refused = $derived.by(() => {
		const e = request.error;
		if (!(e instanceof ApiError)) return undefined;
		if (e.code === 'invalid_body') return m.extaccess_panel_err_reserved();
		if (e.details?.reason === 'panel') return m.extaccess_panel_err_opened();
		if (e.details?.reason === 'foreign') return m.extaccess_panel_err_taken({ name });
		const holder = e.details?.holder;
		return typeof holder === 'string' ? m.extaccess_panel_err_held({ name, component: component(holder) }) : undefined;
	});

	function open(): void {
		if (valid) void request.send(() => openPanel(name));
	}
</script>

<Modal open size="sm" title={m.extaccess_panel_open_title()} onclose={request.close}>
	<p class="text">{m.extaccess_panel_open_text()}</p>
	<form
		onsubmit={(e) => {
			e.preventDefault();
			open();
		}}
	>
		<Input
			label={m.extaccess_panel_name()}
			value={typed}
			error={valid ? refused : m.extaccess_panel_err_name()}
			hint={domain && m.extaccess_panel_address({ address: `https://${name}.${domain}` })}
			disabled={request.busy}
			spellcheck={false}
			maxlength={63}
			oninput={(v) => {
				typed = v;
				request.error = null;
			}}
			fullWidth
		/>
	</form>
	<SaveError title={m.failure_not_done()} error={refused ? null : request.error} />
	{#snippet actions()}
		<Button variant="secondary" size="md" disabled={request.busy} onclick={request.close}>{m.common_cancel()}</Button>
		<Button variant="primary" size="md" disabled={!valid} loading={request.busy} onclick={open}>
			{m.extaccess_panel_open()}
		</Button>
	{/snippet}
</Modal>

<style>
	.text {
		margin: 0 0 18px;
		line-height: 1.4;
	}
</style>
