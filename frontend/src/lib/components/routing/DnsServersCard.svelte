<!-- Серверы DNS движка: выбор и остальные настройки DNS в одной карточке. -->
<script lang="ts">
	import type { ComponentProps, Snippet } from 'svelte';
	import { Card } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import DnsServersFields from './DnsServersFields.svelte';

	/** `children` — остальные настройки DNS. */
	let { children, ...fields }: ComponentProps<typeof DnsServersFields> & { children?: Snippet } = $props();
</script>

<Card>
	<h2 class="kv-title">{m.dns_servers()}</h2>
	<p class="kv-desc">{m.dns_desc()}</p>
	<DnsServersFields {...fields} />
	{@render children?.()}
</Card>
