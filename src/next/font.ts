// Both shared artwork headings use the web's bundled Candara Bold.
export default function localFont({ src }: { src: string }) {
  if (!src.endsWith('/Candarab.ttf')) throw new Error('Unsupported desktop font: ' + src);
  return { style: { fontFamily: 'CassettCandara' } };
}
