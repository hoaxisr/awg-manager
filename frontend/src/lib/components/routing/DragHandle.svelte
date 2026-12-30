<!-- Ручка строки, которую таскают. Клавиатуре и диктору порядок меняют стрелками. -->
<script lang="ts">
	import GripDots from '$lib/components/ui/GripDots.svelte';
	import { m } from '$lib/i18n';
</script>

<span class="awgm-dnd-handle handle" title={m.route_drag()} aria-hidden="true"><GripDots /></span>
