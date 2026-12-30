<script lang="ts">
  // A name that opens the detail of the item it names: a plain `<a href>` to the route of its
  // kind (`lib/entityLinks.ts`), so Back, middle click and the keyboard work and no request is
  // made for the link. Use it for every name in a table that has a detail screen.
  import type { Snippet } from 'svelte';
  import { entityHref, type EntityKind } from '../lib/entityLinks';

  interface Props {
    cluster: string;
    kind: EntityKind;
    name: string;
    /** A section of the detail (`shards`, `settings`) for an index or node. */
    sub?: string;
    /** What the link shows; the name itself when omitted. */
    children?: Snippet;
    class?: string;
    title?: string;
    testid?: string;
  }

  let { cluster, kind, name, sub, children, class: extra = '', title, testid }: Props = $props();
</script>

<a class={extra} href={entityHref(cluster, kind, name, sub)} {title} data-entity-kind={kind} data-testid={testid}>{#if children}{@render children()}{:else}{name}{/if}</a>
