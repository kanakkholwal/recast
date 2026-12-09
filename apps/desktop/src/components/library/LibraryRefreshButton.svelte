<script lang="ts">
import { RefreshCw } from "@recast/icons";
import { Button } from "@recast/ui/button";

interface Props {
	loading: boolean;
	onRefresh: () => void;
	/** Plural, for the accessible name: "exports", "recordings". */
	noun: string;
}

let { loading, onRefresh, noun }: Props = $props();
</script>

<Button
  variant="ghost"
  size="icon-sm"
  onclick={onRefresh}
  disabled={loading}
  aria-label={`Refresh ${noun}`}
  title="Refresh"
>
  <RefreshCw
    size={12}
    class={loading
      ? "motion-safe:animate-spin"
      : "group-active/button:rotate-90 duration-500"}
  />
</Button>
