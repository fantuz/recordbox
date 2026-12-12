-- collection view (all tracks with joined names)
SELECT c.ID, c.Title, a.Name, al.Name, g.Name, k.ScaleName, l.Name, c.BPM, c.Length, c.Rating, c.ColorID, c.StockDate, c.DJPlayCount
FROM djmdContent c
LEFT JOIN djmdArtist a ON a.ID = c.ArtistID
LEFT JOIN djmdAlbum al ON al.ID = c.AlbumID
LEFT JOIN djmdGenre g ON g.ID = c.GenreID
LEFT JOIN djmdKey k ON k.ID = c.KeyID
LEFT JOIN djmdLabel l ON l.ID = c.LabelID
WHERE c.rb_local_deleted = 0;
-- tracks of one file type
SELECT c.ID, c.Title FROM djmdContent c WHERE c.rb_local_deleted = 0 AND c.FileType = 1;
-- per-track cue/file/mixer lookups (2000 tracks)
SELECT c.ID,
  (SELECT count(*) FROM djmdCue q WHERE q.ContentID = c.ID AND q.rb_local_deleted = 0),
  (SELECT f.Path FROM contentFile f WHERE f.ContentID = c.ID AND f.rb_local_deleted = 0 LIMIT 1),
  (SELECT m.GainHigh FROM djmdMixerParam m WHERE m.ContentID = c.ID AND m.rb_local_deleted = 0 LIMIT 1)
FROM djmdContent c WHERE c.rb_local_deleted = 0 LIMIT 2000;
-- largest playlist, in order
SELECT c.ID, c.Title, sp.TrackNo FROM djmdSongPlaylist sp JOIN djmdContent c ON c.ID = sp.ContentID
WHERE sp.PlaylistID = (SELECT PlaylistID FROM djmdSongPlaylist GROUP BY PlaylistID ORDER BY count(*) DESC LIMIT 1)
  AND sp.rb_local_deleted = 0 ORDER BY sp.TrackNo;
-- search box (title or artist)
SELECT c.ID, c.Title, a.Name FROM djmdContent c LEFT JOIN djmdArtist a ON a.ID = c.ArtistID
WHERE c.rb_local_deleted = 0 AND (c.Title LIKE '%love%' OR a.Name LIKE '%love%');
-- artist browser with counts
SELECT a.ID, a.Name, count(*) FROM djmdContent c JOIN djmdArtist a ON a.ID = c.ArtistID
WHERE c.rb_local_deleted = 0 GROUP BY a.ID ORDER BY a.Name;
-- genre browser with counts
SELECT g.Name, count(*) FROM djmdContent c JOIN djmdGenre g ON g.ID = c.GenreID
WHERE c.rb_local_deleted = 0 GROUP BY g.ID ORDER BY g.Name;
-- history with tracks
SELECT h.Name, c.Title FROM djmdSongHistory sh JOIN djmdHistory h ON h.ID = sh.HistoryID JOIN djmdContent c ON c.ID = sh.ContentID
WHERE sh.rb_local_deleted = 0 ORDER BY h.DateCreated, sh.TrackNo;
-- files still needing work (status flags)
SELECT f.ID, f.Path FROM contentFile f WHERE f.rb_local_deleted = 0 AND f.rb_in_progress = 0 AND f.rb_file_hash_dirty = 1;
-- cue rows for 300 tracks
SELECT q.* FROM djmdCue q WHERE q.rb_local_deleted = 0 AND q.ContentID IN (SELECT ID FROM djmdContent WHERE rb_local_deleted = 0 LIMIT 300);
-- changes since a sync point
SELECT ID, rb_local_usn FROM djmdContent WHERE rb_local_usn > (SELECT max(rb_local_usn) - 500 FROM djmdContent) ORDER BY rb_local_usn;
-- contentFile rows of the whole collection
SELECT c.ID, f.Path, f.Size FROM djmdContent c JOIN contentFile f ON f.ContentID = c.ID WHERE c.rb_local_deleted = 0 AND f.rb_local_deleted = 0;
