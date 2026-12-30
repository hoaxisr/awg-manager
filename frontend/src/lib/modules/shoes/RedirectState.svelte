<!-- Перехват DNS (B98): отвечает ли Shoes устройствам дома, и если нет, то почему. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import Notice from '$lib/components/routing/Notice.svelte';
	import PolicyFilterNote from '$lib/components/routing/PolicyFilterNote.svelte';
	import type { ShoesState } from './api';

	/** `off` и `not_running` уже сказаны выключателем, отметкой рядом с ним и плашкой отказа. */
	const SILENT = ['off', 'not_running'];

	const REASONS: Record<string, () => string> = {
		no_fake_dns: m.m_shoes_redirect_no_fake_dns,
		no_iptables: m.m_shoes_redirect_no_iptables,
		no_addresses: m.m_shoes_redirect_no_addresses,
		slow_start: m.m_shoes_redirect_slow_start,
	};

	let { redirect }: { redirect: NonNullable<ShoesState['dnsRedirect']> } = $props();

	const view = $derived.by(() => {
		const { active, reason = '', message = null } = redirect;
		// Бывает и при стоящих правилах: не убрались или не переживут сброс.
		if (reason === 'failed') {
			const text = active ? m.m_shoes_redirect_failed_active() : m.m_shoes_redirect_failed();
			return { tone: 'error', text, details: message } as const;
		}
		if (active) return { tone: 'info', text: m.m_shoes_redirect_on(), details: null } as const;
		if (SILENT.includes(reason)) return null;
		// Причина от более новой сборки.
		return { tone: 'warn', text: (REASONS[reason] ?? m.m_shoes_redirect_unknown)(), details: null } as const;
	});
</script>

{#if view}
	<Notice tone={view.tone} details={view.details}>{view.text}</Notice>
{/if}
{#if redirect.active}
	<PolicyFilterNote />
{/if}
