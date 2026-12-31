<!-- «Новый туннель», вставлено то, что разбирает PhobosWG: что это, ход, отказ и вопрос о сертификате. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import ComponentNotice from './ComponentNotice.svelte';
	import type { PhobosImport } from './import.svelte';
	import type { Component } from './state.svelte';
	import { certText } from './texts';

	interface Props {
		phobos: PhobosImport;
		component: Component;
		/** Согласие на сертификат дано: импорт с отпечатком. */
		onaccept: () => void;
	}

	let { phobos, component, onaccept }: Props = $props();

	/** Отпечаток парами через двоеточие, как его показывает браузер. */
	const print = $derived(phobos.cert?.sha256.toUpperCase().match(/../g)?.join(':') ?? '');
</script>

{#if component === 'absent' || component === 'down'}
	<ComponentNotice absent={component === 'absent'} text={m.m_phobos_component_for_import()} />
{/if}
{#if phobos.waiting}
	<Notice text={m.m_phobos_import_wait_text()}>
		<b>{m.m_phobos_import_wait({ host: phobos.waiting })}</b>
	</Notice>
{/if}
{#if phobos.error}
	<p class="refused" role="alert">{phobos.error}</p>
{/if}

{#if phobos.cert}
	<ConfirmModal
		open
		title={m.m_phobos_cert_title()}
		message={certText(phobos.cert.reason, phobos.cert.host)}
		confirmLabel={m.m_phobos_cert_accept()}
		variant="primary"
		onConfirm={onaccept}
		onClose={() => phobos.decline()}
	>
		<p class="cap">{m.m_phobos_cert_print()}</p>
		<p class="kv-mono print">{print}</p>
		<p class="how">{m.m_phobos_cert_how()}</p>
	</ConfirmModal>
{/if}

<style>
	b {
		font-weight: 500;
	}

	.refused {
		margin: 8px 0 0;
		font-size: 13px;
		color: var(--color-error);
		overflow-wrap: anywhere;
	}

	.cap {
		margin: 14px 0 2px;
		font-size: 12px;
		color: var(--color-text-muted);
	}

	.print {
		margin: 0;
		line-height: 1.6;
		overflow-wrap: anywhere;
	}

	.how {
		margin: 14px 0 0;
		font-size: 13px;
		color: var(--color-text-secondary);
	}
</style>
