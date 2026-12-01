// Covers read `artwork.version`, so a change to Game Journal's art makes them ask again (`api.setArtwork`).
export const artwork = $state({ version: 0 })
