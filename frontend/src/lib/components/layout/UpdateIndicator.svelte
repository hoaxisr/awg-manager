<!-- Значок в шапке: вышла новая версия. -->
<script lang="ts">
	import { CircleArrowUp } from 'lucide-svelte';
	import { IconButton } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { coreUpdate } from '$lib/stores/coreUpdate';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';

	const latest = $derived($coreUpdate.data?.latest);
	const label = $derived(latest ? m.update_indicator({ version: latest.version }) : '');
</script>

{#if latest}
	<IconButton ariaLabel={label} title={label} href={UPDATES_HREF}>
		<CircleArrowUp size={16} aria-hidden="true" />
	</IconButton>
{/if}
