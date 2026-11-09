import type { CSSProperties, ImgHTMLAttributes, Ref } from 'react';

type Props = Omit<ImgHTMLAttributes<HTMLImageElement>, 'src'> & {
  src: string | { src: string }; fill?: boolean; priority?: boolean; quality?: number; unoptimized?: boolean;
  placeholder?: string; blurDataURL?: string; loader?: unknown; ref?: Ref<HTMLImageElement>;
};
const FILL: CSSProperties = { position: 'absolute', inset: 0, width: '100%', height: '100%' };

export default function Image({ src, fill, priority, quality: _q, unoptimized: _u, placeholder: _l, blurDataURL: _b, loader: _d, style, ...rest }: Props) {
  return <img {...rest} src={typeof src === 'string' ? src : src.src} loading={priority ? 'eager' : rest.loading ?? 'lazy'} style={fill ? { ...FILL, ...style } : style} />;
}
