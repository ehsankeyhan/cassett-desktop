import type { ComponentProps } from 'react';
import LibraryShell from '@/components/my-library/shell/LibraryShell.tsx?original';
import DjStudio from '@/components/sections/DjStudioHeaderCta.tsx?original';

// The shared shell hides trailing actions on phones, where LibraryKinds already includes DJ.
export default function DesktopLibrary(props: ComponentProps<typeof LibraryShell>) {
  return <LibraryShell {...props} trailing={props.hub ? <><DjStudio />{props.trailing}</> : props.trailing} />;
}
