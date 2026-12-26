<script lang="ts">
	import { page } from '$app/state';
	import { PageProblem } from '$lib/components/layout';
</script>

<PageProblem status={page.status} message={page.error?.message} />
