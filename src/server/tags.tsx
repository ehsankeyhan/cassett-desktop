import type { ComponentProps } from 'react';
import TagPlaylists from '@/components/playlist-tags/TagPlaylists';
import { notFound } from '../next/navigation';
import { api } from './api';

type Props = ComponentProps<typeof TagPlaylists>;
type TagPage = {
  tag: Pick<Props, 'slug' | 'name' | 'nameFa'>;
  items: Props['initialItems'];
  nextCursor: Props['initialCursor'];
};

export default async function Playlists({ params }: { params: Promise<{ tag: string }> }) {
  const { tag } = await params;
  const page = await api<TagPage>('/api/v3/playlists/tag/' + encodeURIComponent(tag));
  if (!page) notFound();
  return <TagPlaylists {...page.tag} initialItems={page.items} initialCursor={page.nextCursor} />;
}
