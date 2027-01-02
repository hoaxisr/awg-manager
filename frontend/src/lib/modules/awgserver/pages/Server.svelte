<script lang="ts">
	import { page } from '$app/stores';
	import { ServerPage } from '$lib/modules/awgserver';

	const id = $derived($page.params.id ?? '');
</script>

{#key id}<ServerPage {id} />{/key}
