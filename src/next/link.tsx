import type { AnchorHTMLAttributes, MouseEvent, Ref } from 'react';
import { go } from './router';

type Props = Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'href'> & {
  href: string | { pathname?: string; query?: Record<string, string> };
  replace?: boolean; prefetch?: boolean; scroll?: boolean; shallow?: boolean; ref?: Ref<HTMLAnchorElement>;
};

export default function Link({ href, replace, prefetch: _p, scroll: _s, shallow: _h, onClick, ...rest }: Props) {
  const to = typeof href === 'string' ? href : `${href.pathname ?? ''}${href.query ? `?${new URLSearchParams(href.query)}` : ''}`;
  const open = (event: MouseEvent<HTMLAnchorElement>) => {
    onClick?.(event);
    if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.shiftKey || rest.target === '_blank') return;
    event.preventDefault();
    go(to, replace);
  };
  return <a {...rest} href={to} onClick={open} />;
}
