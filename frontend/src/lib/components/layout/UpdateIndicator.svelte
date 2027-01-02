<!-- Значок в шапке: вышла новая версия AWG Manager или компонентов. -->
<script lang="ts">
	import { CircleArrowUp } from 'lucide-svelte';
	import { IconButton } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { coreUpdate } from '$lib/stores/coreUpdate';
	import { modules } from '$lib/stores/modules';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';

	const latest = $derived($coreUpdate.data?.latest);
	const components = $derived($modules.data?.filter((r) => r.update).length ?? 0);
	const label = $derived(
		latest && !components ? m.update_indicator({ version: latest.version }) : m.update_indicator_count({ count: components + Number(Boolean(latest)) }),
	);
</script>

{#if latest || components}
	<IconButton ariaLabel={label} title={label} href={UPDATES_HREF}>
		<CircleArrowUp size={16} aria-hidden="true" />
	</IconButton>
{/if}
