import QtQuick
import QtQuick.Layouts
import Md3
import PixelMusic.Core
import ".."

// Главная: сверху сцена «Радио» (сиды станций на орбите), ниже — полки Home.shelves: «Быстрый доступ»,
// «Недавно прослушанное», «Сделано для вас», «Продолжить подкасты», «Топ-исполнители», «Топ-треки».
Page {
    id: page

    title: I18n.t("Home")
    showHeader: false

    readonly property bool signedIn: Auth.state === "signedIn"
    // YouTube Music shelves load signed out too (YouTube Music's anonymous home feed); signing in or out
    // reloads them (HomeService watches the YouTube account)
    readonly property bool youtubeHome: true
    readonly property bool compact: width < 760
    // Полки: Repeater по составу полок [{key, kind}] — он меняется, только если полки добавились, ушли
    // или переставились. Данные полки кладутся в её Loader на месте и только если изменились: обновление
    // «Недавно прослушанного» не пересоздаёт «Сделано для вас» и остальные плитки.
    // The shelves as a ListModel updated by difference (_syncShelves): new shelves are inserted, gone ones removed,
    // moved ones moved, and the shelves already on screen keep their delegates. (It was a JS array: every change —
    // e.g. the next page of the feed arriving while scrolling — rebuilt all shelves, the page collapsed and regrew
    // and every cover reloaded from its placeholder: the flicker and dark tiles while scrolling.)
    ListModel { id: shelfModel }
    readonly property int shelfCount: shelfModel.count
    // Material 3 Expressive containers: every shelf sits in a solid, fully rounded section card (the look of the
    // listening-stats card), its tiles and rows one tone up (surfaceContainerHighest) inside it
    readonly property real sectionPad: page.compact ? 16 : 20
    // "Your Mix", "Daily Mix" and "Recently played" (HomeMixes, from the local listening history) take a
    // place among the shelves: after the quick picks when the feed has them, else first. Nothing played —
    // no block.
    readonly property bool hasMixes: (Home.recentlyPlayed ?? []).length > 0
    // "From your Last.fm" (LastFmHomeShelf): Settings → Last.fm Integration → Explore recommendations
    readonly property bool hasLastFm: LastFm.connected && Settings.lastfmExplore
    onHasLastFmChanged: _syncShelves()
    function _syncShelves() {
        const list = (signedIn ? (Home.shelves ?? []) : []).concat(youtubeHome ? (Home.youtubeShelves ?? []) : [])
        const quick = list.findIndex(s => (s.key ?? "") === "quick" || (s.key ?? "") === "quickPicks" || /quick/i.test(s.title ?? ""))
        if (hasLastFm)
            list.splice(Math.min(quick + 2, list.length), 0, { key: "lastfmFeed", kind: "lastfm" })
        if (hasMixes)
            list.splice(quick + 1, 0, { key: "homeMixes", kind: "mixes" })
        // "Similar to <your most played artist>" a few shelves down, unless YouTube Music sent such a shelf itself
        if (hasMixes && !list.some(s => /similar/i.test(s.strapline ?? "")))
            list.splice(Math.min(quick + 4, list.length), 0, { key: "similarArtist", kind: "similar" })
        const ids = list.map(s => ({ key: String(s.key ?? ""), kind: String(s.kind ?? ""), variant: String(s.variant ?? "") }))
        for (let i = 0; i < ids.length; ++i) {
            const want = ids[i]
            const have = i < shelfModel.count ? shelfModel.get(i) : null
            if (have && have.key === want.key && have.kind === want.kind && have.variant === want.variant)
                continue
            let j = -1
            for (let k = i + 1; k < shelfModel.count; ++k) {
                const e = shelfModel.get(k)
                if (e.key === want.key && e.kind === want.kind && e.variant === want.variant) {
                    j = k
                    break
                }
            }
            if (j >= 0)
                shelfModel.move(j, i, 1)
            else
                shelfModel.insert(i, want)
        }
        if (shelfModel.count > ids.length)
            shelfModel.remove(ids.length, shelfModel.count - ids.length)
        for (let i = 0; i < list.length; ++i) {
            const loader = shelfRepeater.itemAt(i)
            if (!loader)
                continue
            const json = JSON.stringify(list[i])
            if (loader.json !== json) {
                loader.json = json
                loader.shelfData = list[i]
            }
        }
    }
    Connections {
        target: Home
        function onShelvesChanged() { page._syncShelves() }
        function onYoutubeShelvesChanged() { page._syncShelves(); Qt.callLater(page._maybeMore) }
        function onYoutubeChanged() { Qt.callLater(page._maybeMore) }
    }
    // More YouTube Music shelves ("Similar to …", community playlists, …) as the end of the feed comes near:
    // the first page holds only a few, the rest arrive through the continuation
    function _maybeMore() {
        if (!visible || !youtubeHome || !Home.youtubeHasMore || Home.youtubeLoading || Home.youtubeError !== "")
            return
        if (flickable.contentHeight - flickable.contentY - flickable.height < 1600)
            Home.moreYouTube()
    }
    Connections {
        target: page.flickable
        function onContentYChanged() { page._maybeMore() }
    }
    // --set homeScroll=<px> (screenshots): scroll there as soon as the feed has grown that long
    Timer {
        readonly property real target: page.Window.window ? (page.Window.window.homeScroll ?? 0) : 0
        running: target > 0
        interval: 500
        repeat: true
        onTriggered: {
            const max = page.flickable.contentHeight - page.flickable.height
            page.flickable.contentY = Math.max(0, Math.min(target, max))
            if (max >= target)
                stop()
        }
    }
    // "See all" of a YouTube Music shelf: its full page when it has one, else every item it holds
    function openShelf(shelf) {
        router.push("shelf", { shelf: shelf })
    }
    function canSeeAll(shelf) {
        return (shelf.key ?? "").startsWith("youtube:")
            && ((shelf.browseId ?? "") !== "" || (shelf.items ?? []).length > 4)
    }
    onHasMixesChanged: _syncShelves()
    onSignedInChanged: _syncShelves()

    onVisibleChanged: {
        if (visible && signedIn)
            Home.refresh(false)
        if (visible && youtubeHome)
            Home.refreshYouTube(false)
    }
    Component.onCompleted: {
        _syncShelves()
        if (signedIn)
            Home.refresh(false)
        if (youtubeHome)
            Home.refreshYouTube(false)
    }
    Connections {
        target: Auth
        function onSignedIn() { Home.refresh(false) }
    }

    function notify(text, actionText, onAction) {
        const w = page.Window.window
        if (w && typeof w.notify === "function")
            w.notify(text, actionText ?? "", onAction ?? null)
    }
    // Прокрутить к сцене радио (после «Радио по треку» из меню)
    function scrollToTop() { flickable.contentY = 0 }

    // ---- Refresh: pull past the top (wheel / touchpad) or click the "Home" title ----
    // the feed is fetched again; the shelves on screen stay until the new ones arrive and are swapped in place by
    // _syncShelves (no blank page, no jump), with the pull indicator spinning until the feed is in
    readonly property bool loadingFeed: Home.loading || (youtubeHome && Home.youtubeLoading)
    property bool refreshing: false
    // a refresh also turns "Similar to" to another of the top artists
    property int similarTurn: 0
    function refresh() {
        similarTurn++
        flickable.scrollTo(flickable.minY, true)
        refreshing = true
        refreshFloor.restart()
        if (signedIn)
            Home.refresh(true)
        if (youtubeHome)
            Home.refreshYouTube(true)
    }
    // the spinner stays at least this long: a cached answer would only flash it
    Timer { id: refreshFloor; interval: 700; onTriggered: if (!page.loadingFeed) page.refreshing = false }
    onLoadingFeedChanged: if (!loadingFeed && !refreshFloor.running) refreshing = false
    // how far the pull has come (px), easing back when the wheel lets go
    property real pull: 0
    // about four deliberate wheel notches (150 px × 0.5 each), or a long touchpad pull
    // about eight deliberate wheel notches after the page has come to rest at the top, or a long touchpad pull
    readonly property real pullThreshold: 320
    // A pull counts only once the page has rested at the top: the wheel notches and touchpad inertia that carry a
    // normal scroll up to the top kept arriving after it got there and refreshed the feed by themselves
    property real _lastMoved: 0
    property real _lastRefresh: 0
    property real _lastPullEvent: 0
    readonly property int restBeforePull: 900
    Connections {
        target: page.flickable
        function onContentYChanged() { page._lastMoved = Date.now() }
        function onPulledPastTop(dy) {
            const now = Date.now()
            const quiet = now - page._lastPullEvent
            page._lastPullEvent = now
            if (page.refreshing || now - page._lastRefresh < 1500)
                return
            // a pull already under way keeps going; a new one waits until the page has stood still at the top and
            // the wheel has paused (touchpad inertia streams on without a pause, so it never starts one)
            if (page.pull <= 0 && (now - page._lastMoved < page.restBeforePull || quiet < 400))
                return
            // each event adds at most 40: one fast flick or a burst of inertia cannot reach the threshold by itself
            page.pull = Math.min(page.pullThreshold * 1.2, page.pull + Math.min(40, dy * 0.4))
            pullRelease.restart()
            if (page.pull >= page.pullThreshold) {
                page.pull = 0
                page._lastRefresh = now
                page.refresh()
            }
        }
    }
    Timer { id: pullRelease; interval: 300; onTriggered: page.pull = 0 }

    // the pull indicator: drops in from the top edge, turns with the pull, spins while the feed loads
    Item {
        id: pullIndicator
        parent: page
        z: 10
        x: (page.width - width) / 2
        width: 48
        height: 48
        readonly property real shown: page.refreshing ? 1 : Math.min(1, page.pull / page.pullThreshold)
        y: -height + shown * (height + 16)
        opacity: shown > 0.02 ? 1 : 0
        visible: opacity > 0
        Behavior on y { enabled: !Theme.reducedMotion; NumberAnimation { duration: Theme.motion.spatialFast; easing.type: Easing.OutCubic } }
        Behavior on opacity { NumberAnimation { duration: Theme.motion.effectsFast } }
        Rectangle {
            id: pullDisc
            anchors.fill: parent
            radius: width / 2
            color: Theme.primaryContainer
        }
        Elevation { target: pullDisc; level: 2 }
        LoadingIndicator {
            anchors.centerIn: parent
            size: 36
            visible: page.refreshing
        }
        Icon {
            anchors.centerIn: parent
            visible: !page.refreshing
            name: "refresh"
            size: 24
            weight: 600
            color: Theme.fgPrimaryContainer
            rotation: 300 * pullIndicator.shown
            opacity: 0.4 + 0.6 * pullIndicator.shown
        }
    }

    // ---- Плитки: открыть / играть / меню ----
    function openEntry(e) {
        const k = e.kind ?? ""
        if (k === "dj")             // у DJ нет списка треков: плитка сразу включает его
            playEntry(e)
        else if (k === "liked")
            router.push("liked")
        else if (k === "playlist")
            router.push("playlist", { playlistId: e.id, playlistTitle: e.title ?? "", cover: e.cover ?? "" })
        else if (k === "radio")     // id — сид (spotify:track:…), uri — станция; Radio.open понимает оба
            router.push("radio", { seed: (e.id ?? "") !== "" ? e.id : (e.uri ?? "") })
        else if (e.uri)
            Catalog.openUri(e.uri)
    }
    // играет (или стоит на паузе) именно отсюда
    function isCurrent(e) {
        return Player.hasTrack && ((e.kind ?? "") === "liked" ? Player.source === "liked"
                                   : (e.uri ?? "") !== "" && Player.contextUri === e.uri)
    }
    // toggle — кнопка на плитке: у играющего отсюда она показывает паузу и ставит на паузу, а не запускает
    // заново (у радио — без новой подборки из 50 треков); «Слушать» в меню только продолжает
    function playEntry(e, toggle) {
        const k = e.kind ?? ""
        if (isCurrent(e)) {
            if (toggle !== false || !Player.playing)
                Player.togglePlay()
            return
        }
        if (k === "liked") {
            if (Library.liked && Library.liked.count > 0)
                Player.playFrom(Library.liked, 0)
            else if (e.uri)
                Player.playContext(e.uri, "")
        } else if (k === "radio") {
            Radio.playStation(e.uri, e.title ?? "")
        } else if (e.uri) {
            Player.playContext(e.uri, "")
        }
    }
    function isPlaying(e) {
        return Player.playing && (e.uri ?? "") !== "" && Player.contextUri === e.uri
    }
    property var _menuEntry: null
    function showMenu(e, point) {
        _menuEntry = e
        const k = e.kind ?? ""
        const items = [{ id: "play", text: I18n.t("Play"), icon: "play_arrow" }]
        if (k !== "radio" && k !== "artist" && k !== "dj")
            items.push({ id: "shuffle", text: I18n.t("Shuffle play"), icon: "shuffle", enabled: k === "liked" || !!Player.shuffleContext })
        if (k === "playlist" || k === "album" || k === "artist")
            items.push({ id: "radio", text: ({ playlist: I18n.t("Playlist radio"), album: I18n.t("Album radio"), artist: I18n.t("Artist radio") })[k], icon: "radio",
                         enabled: !Radio.locked })
        if (k !== "liked" && k !== "radio" && k !== "dj" && (e.uri ?? "") !== "") {
            const pinned = Library.pinsRevision >= 0 && Library.isPinned(e.uri)
            items.push({ separator: true }, { id: "pin", text: pinned ? I18n.t("Unpin") : I18n.t("Pin in library"), icon: "push_pin", hint: I18n.t("local") },
                       { id: "link", text: I18n.t("Copy link"), icon: "content_copy" })
        }
        tileMenu.open(items, tileMenu.mapFromItem(null, point.x, point.y))
    }
    function _menuAction(id) {
        const e = _menuEntry
        if (!e)
            return
        if (id === "play")
            playEntry(e, false)
        else if (id === "shuffle")
            e.kind === "liked" ? Player.shuffleFrom(Library.liked) : Player.shuffleContext(e.uri)
        else if (id === "radio") {
            Radio.playStation(e.uri, e.title ?? "")
            notify(I18n.t("“{0}” radio", e.title ?? ""))
        } else if (id === "pin") {
            const was = Library.isPinned(e.uri)
            Library.togglePin(e.uri)
            notify(was ? I18n.t("Unpinned") : I18n.t("Pinned — in this app only"))
        } else if (id === "link") {
            Catalog.copyLink(Catalog.uriUrl(e.uri))
            notify(I18n.t("Link copied"))
        }
    }

    // ---- Полки ----
    ColumnLayout {
        Layout.fillWidth: true
        visible: page.signedIn || page.youtubeHome
        spacing: 12

        // Loading: placeholder section cards shaped like the real shelves (same card, padding, title and tile sizes),
        // softly pulsing, so the shelves land where the placeholders stood instead of pushing the page about
        Column {
            id: skeleton
            visible: page.loadingFeed && page.shelfCount === 0
            Layout.fillWidth: true
            spacing: 12
            SequentialAnimation on opacity {
                running: skeleton.visible && !Theme.reducedMotion && !Theme.quiet
                loops: Animation.Infinite
                NumberAnimation { to: 0.55; duration: 700; easing.type: Easing.InOutSine }
                NumberAnimation { to: 1; duration: 700; easing.type: Easing.InOutSine }
            }
            // quick picks: a list of rows in two columns
            SkeletonSection {
                width: parent.width
                SkeletonList {
                    width: parent.width
                    columns: page.compact ? 1 : 2
                    rows: page.compact ? 4 : 8
                    numbered: true
                    tone: Theme.surfaceContainerHighest
                    pulse: false
                }
            }
            Repeater {
                model: 2
                SkeletonSection {
                    width: skeleton.width
                    SkeletonTiles { width: parent.width }
                }
            }
        }

        EmptyState {
            visible: Home.errorText !== "" && page.shelfCount === 0 && !Home.loading
            Layout.alignment: Qt.AlignHCenter
            Layout.topMargin: 24
            icon: "cloud_off"
            title: I18n.t("Couldn't load shelves")
            text: Home.errorText
            actionText: I18n.t("Retry")
            actionIcon: "refresh"
            onAction: Home.refresh(true)
        }

        Repeater {
            id: shelfRepeater
            model: shelfModel
            // _syncShelves puts the shelf's data here; the loaded shelf reads it from its Loader (`parent.shelfData`)
            Rectangle {
                id: section
                required property string key            // ListModel roles (shelfModel)
                required property string kind
                required property string variant
                property var shelfData: ({})
                property string json
                // HomeMixes brings its own cards
                readonly property bool card: section.kind !== "mixes"
                readonly property real pad: card ? page.sectionPad : 0
                Layout.fillWidth: true
                implicitHeight: shelf.item ? shelf.item.implicitHeight + 2 * pad : 0
                visible: shelf.item !== null && shelf.item.implicitHeight > 0
                radius: Theme.shape.extraLarge
                color: card ? Theme.surfaceContainerHigh : "transparent"
                // a new shelf fades in in place (the feed's next page, a refresh) instead of popping
                NumberAnimation on opacity { from: 0; to: 1; duration: Theme.motion.effectsDefault; running: !Theme.reducedMotion }
                Loader {
                    id: shelf
                    readonly property var shelfData: section.shelfData
                    x: section.pad
                    y: section.pad
                    width: parent.width - 2 * section.pad
                    sourceComponent: section.key === "quick"
                            ? (section.variant === "list" ? quickPicksShelf : quickShelf)
                        : section.key === "quickPicks" ? quickPicksShelf
                        : section.kind === "mixes" ? mixesShelf
                        : section.kind === "lastfm" ? lastfmShelf
                        : section.kind === "similar" ? similarShelf
                        : section.kind === "tracks" ? tracksShelf
                        : rowShelf
                }
            }
        }

        // the next page of the YouTube Music feed is on its way
        SkeletonSection {
            Layout.fillWidth: true
            visible: page.youtubeHome && Home.youtubeLoading && page.shelfCount > 0 && !page.refreshing
            opacity: 0.7
            SkeletonList {
                width: parent.width
                columns: page.compact ? 1 : 2
                rows: page.compact ? 4 : 8
                numbered: true
                tone: Theme.surfaceContainerHighest
            }
        }
        SkeletonSection {
            Layout.fillWidth: true
            visible: page.youtubeHome && Home.youtubeLoading && page.shelfCount > 0 && !page.refreshing
            opacity: 0.7
            SkeletonTiles { width: parent.width }
        }
        Button {
            Layout.alignment: Qt.AlignHCenter
            visible: page.youtubeHome && Home.youtubeError !== "" && Home.youtubeHasMore && page.shelfCount > 0
            text: I18n.t("Retry")
            icon: "refresh"
            style: "tonal"
            onClicked: Home.moreYouTube()
        }
    }

    // Saved past queues (PixelPlayer's "Queue history"), hidden while there are none
    HomeStatsCard {
        Layout.fillWidth: true
        Layout.topMargin: 12
        compact: page.compact
        onSeeAll: router.push("settings", { category: "stats" })
    }

    QueueHistoryShelf {
        Layout.fillWidth: true
        Layout.topMargin: 12
    }

    // a placeholder shelf: the section card with a title bar, its content below
    component SkeletonSection: Rectangle {
        id: skelCard
        default property alias body: skelBody.data
        implicitHeight: skelBody.implicitHeight + 2 * page.sectionPad
        radius: Theme.shape.extraLarge
        color: Theme.surfaceContainerHigh
        Column {
            id: skelBody
            x: page.sectionPad
            y: page.sectionPad
            width: skelCard.width - 2 * page.sectionPad
            spacing: 16
            Rectangle { width: 180; height: 22; radius: 11; color: Theme.surfaceContainerHighest }
        }
    }
    // a row of placeholder tiles, cut at the card's edge
    component SkeletonTiles: Item {
        implicitHeight: skelTileRow.implicitHeight
        clip: true
        Row {
            id: skelTileRow
            spacing: 16
            Repeater { model: 8; SkeletonTile { size: 168; tone: Theme.surfaceContainerHighest } }
        }
    }

    // Quick Picks - 2-column track grid with numbering (SoundWave style)
    Component {
        id: quickPicksShelf
        ColumnLayout {
            readonly property var shelfData: parent ? parent.shelfData : ({})
            spacing: 12
            QuickPicksShelf {
                Layout.fillWidth: true
                tracks: shelfData.items ?? []
                compact: page.compact
                title: shelfData.title ?? I18n.t("Quick picks")
                showMore: (shelfData.items ?? []).length > 8
                onActivated: (track, index) => {
                    Player.rememberTrack(track)
                    Player.playTracks(shelfData.items, index)
                }
                onTrackMenuRequested: (track, position) => page.showMenu(track, position)
            }
        }
    }

    // "Your Mix", "Daily Mix", "Recently played"
    Component {
        id: mixesShelf
        HomeMixes {
            compact: page.compact
            onSeeAll: mix => router.push("mix", { mix: mix })
        }
    }

    // "Similar to <artist>": the artists paired with the one played most
    Component {
        id: similarShelf
        HomeSimilarShelf { sectionPad: page.sectionPad; turn: page.similarTurn }
    }

    // "From your Last.fm": recent scrobbles, top albums, friends
    Component {
        id: lastfmShelf
        LastFmHomeShelf { sectionPad: page.sectionPad }
    }

    // «Быстрый доступ»: сетка 2–4 колонки
    Component {
        id: quickShelf
        ColumnLayout {
            readonly property var shelfData: parent ? parent.shelfData : ({})
            spacing: 12
            SectionHeader { text: shelfData.title ?? "" }
            GridLayout {
                Layout.fillWidth: true
                columns: Math.max(2, Math.min(4, Math.floor((page.width - 2 * page.sideMargin - 2 * page.sectionPad) / 300)))
                columnSpacing: 10
                rowSpacing: 10
                Repeater {
                    model: shelfData.items ?? []
                    QuickAccessTile {
                        required property var modelData
                        Layout.fillWidth: true
                        entry: modelData
                        onClicked: page.openEntry(modelData)
                        onPlayClicked: page.playEntry(modelData)
                        onMenuRequested: p => page.showMenu(modelData, p)
                    }
                }
            }
        }
    }

    // Топ-треки: две колонки строк (в узком окне — одна), «Показать ещё»
    Component {
        id: tracksShelf
        ColumnLayout {
            id: tracksCol
            readonly property var shelfData: parent ? parent.shelfData : ({})
            readonly property var tracks: shelfData.items ?? []
            property bool expanded: false
            spacing: 12
            Label {
                visible: text !== ""
                Layout.topMargin: 8
                Layout.bottomMargin: -12
                text: (tracksCol.shelfData.strapline ?? "").toUpperCase()
                type: "labelMedium"
                weight: 600
                color: Theme.fgSurfaceVariant
            }
            SectionHeader {
                text: tracksCol.shelfData.title ?? ""
                tracks: tracksCol.tracks
                actionText: page.canSeeAll(tracksCol.shelfData) ? I18n.t("See all")
                    : tracksCol.tracks.length > 8 ? (tracksCol.expanded ? I18n.t("Show less") : I18n.t("Show more")) : ""
                onAction: page.canSeeAll(tracksCol.shelfData) ? page.openShelf(tracksCol.shelfData)
                                                              : tracksCol.expanded = !tracksCol.expanded
            }
            GridLayout {
                Layout.fillWidth: true
                Layout.leftMargin: -12
                Layout.rightMargin: -12
                columns: page.compact ? 1 : 2
                columnSpacing: 16
                rowSpacing: 0
                Repeater {
                    model: tracksCol.expanded ? tracksCol.tracks : tracksCol.tracks.slice(0, 8)
                    TrackRow {
                        required property var modelData
                        required property int index
                        Layout.fillWidth: true
                        number: index + 1
                        showAlbum: false
                        track: modelData
                        trackId: modelData.trackId ?? ""
                        title: modelData.title ?? ""
                        version: modelData.version ?? ""
                        artists: modelData.artists ?? ""
                        artistRefs: modelData.artistRefs ?? []
                        albumId: modelData.albumId ?? ""
                        album: modelData.album ?? ""
                        cover: modelData.cover ?? ""
                        uri: modelData.uri ?? ""
                        durationMs: modelData.durationMs ?? 0
                        explicit: modelData.explicit ?? false
                        available: modelData.available ?? true
                        liked: Library.likesRevision >= 0 && Library.isLiked(trackId)
                        current: trackId !== "" && trackId === Player.trackId
                        onActivated: {
                            // строка главной приходит из Web API, а не из каталога: без неё экран ждал бы звука
                            Player.rememberTrack(modelData)
                            Player.playTracks(tracksCol.tracks, index)
                        }
                        onLikeClicked: Library.toggleLike(modelData)
                    }
                }
            }
        }
    }

    // Горизонтальная полка (плитки, выпуски, исполнители): стрелки листают, колесо листает страницу
    Component {
        id: rowShelf
        ColumnLayout {
            id: rowCol
            readonly property var shelfData: parent ? parent.shelfData : ({})
            readonly property string kind: shelfData.kind ?? "tiles"
            // Полка шире страницы? Условие для стрелок листания (см. ниже, почему не через `visible`)
            readonly property bool scrollable: strip.contentWidth > strip.width + 1
            spacing: 12
            RowLayout {
                Layout.fillWidth: true
                Layout.topMargin: 8
                spacing: 8
                z: 1        // подсказка у «ⓘ» длиннее строки заголовка: поверх плиток полки, а не под ними
                // "Similar to <artist>": the artist's picture by the title
                Avatar {
                    visible: (rowCol.shelfData.thumbnail ?? "") !== ""
                    Layout.rightMargin: 4
                    size: 48
                    shape: "circle"
                    name: rowCol.shelfData.title ?? ""
                    source: rowCol.shelfData.thumbnail ?? ""
                }
                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.maximumWidth: Math.ceil(Math.max(titleLabel.implicitWidth, straplineLabel.implicitWidth))
                    spacing: 0
                    Label {
                        id: straplineLabel
                        visible: text !== ""
                        Layout.fillWidth: true
                        text: (rowCol.shelfData.strapline ?? "").toUpperCase()
                        type: "labelMedium"
                        weight: 600
                        color: Theme.fgSurfaceVariant
                        elide: Text.ElideRight
                    }
                    Label {
                        id: titleLabel
                        Layout.fillWidth: true
                        text: rowCol.shelfData.title ?? ""
                        type: "headlineSmall"
                        weight: 600
                        elide: Text.ElideRight
                    }
                }
                Icon {
                    visible: rowCol.shelfData.key === "madeForYou"
                    name: "info"
                    size: 20
                    color: Theme.fgSurfaceVariant
                    HoverHandler { id: infoHover }
                    Rectangle {
                        visible: infoHover.hovered
                        x: 28
                        y: -8
                        z: 10
                        width: 300
                        height: tip.implicitHeight + 16
                        radius: Theme.shape.small
                        color: Theme.inverseSurface
                        Label {
                            id: tip
                            x: 10
                            y: 8
                            width: parent.width - 20
                            text: I18n.t("Personal playlists and mixes from Spotify’s “Made For You” page — read through your account session")
                            type: "bodySmall"
                            color: Theme.fgInverseSurface
                            wrapMode: Text.WordWrap
                        }
                    }
                }
                Label {
                    visible: rowCol.shelfData.key === "topArtists"
                    text: I18n.t("last 4 weeks")
                    type: "bodySmall"
                    color: Theme.fgSurfaceVariant
                }
                Item { Layout.fillWidth: true }
                Button {
                    visible: page.canSeeAll(rowCol.shelfData)
                    text: I18n.t("See all")
                    style: "text"
                    onClicked: page.openShelf(rowCol.shelfData)
                }
                // Стрелки не скрываются через `visible`: показ/скрытие меняет ширину строки, от неё
                // зависит `strip.width`, и условие «контент шире полки» начинало мигать — ColumnLayout
                // переполировывался бесконечно (в раскладке полки «possible polish() loop», карточки
                // наезжали друг на друга). Место под стрелки занято всегда, а невидимые выключены.
                IconButton {
                    icon: "chevron_left"
                    size: "xs"
                    enabled: rowCol.scrollable && !strip.atXBeginning
                    opacity: rowCol.scrollable ? 1 : 0
                    onClicked: strip.pageBy(-1)
                }
                IconButton {
                    icon: "chevron_right"
                    size: "xs"
                    enabled: rowCol.scrollable && !strip.atXEnd
                    opacity: rowCol.scrollable ? 1 : 0
                    onClicked: strip.pageBy(1)
                }
            }
            ListView {
                id: strip
                Layout.fillWidth: true
                // the strip reaches the section card's edges, so tiles scroll out under its rounded sides
                Layout.leftMargin: -page.sectionPad
                Layout.rightMargin: -page.sectionPad
                Layout.preferredHeight: rowCol.kind === "episodes" ? 104 : rowCol.kind === "artists" ? 200 : 220
                orientation: ListView.Horizontal
                SideScroll { flickable: strip }
                spacing: 24
                leftMargin: page.sectionPad
                rightMargin: page.sectionPad
                interactive: false
                clip: true
                // плитки за краем не создаются, ушедшие за край переиспользуются
                reuseItems: true
                cacheBuffer: 360
                model: rowCol.shelfData.items ?? []
                function pageBy(dir) {
                    const target = Math.max(originX - leftMargin, Math.min(originX + contentWidth - width + rightMargin,
                                            contentX + dir * (width - 120)))
                    scrollAnim.to = target
                    scrollAnim.restart()
                }
                NumberAnimation {
                    id: scrollAnim
                    target: strip
                    property: "contentX"
                    duration: Theme.reducedMotion === true ? 0 : Theme.motion.spatialDefault
                    easing.type: Easing.BezierSpline
                    easing.bezierCurve: Theme.motion.emphasized
                }
                // Shift + колесо — листать полку
                WheelHandler {
                    acceptedModifiers: Qt.ShiftModifier
                    onWheel: event => {
                        const d = event.angleDelta.y !== 0 ? event.angleDelta.y : event.angleDelta.x
                        strip.contentX = Math.max(strip.originX - strip.leftMargin,
                            Math.min(strip.originX + strip.contentWidth - strip.width + strip.rightMargin, strip.contentX - d))
                    }
                }
                delegate: Loader {
                    required property var modelData
                    sourceComponent: rowCol.kind === "episodes" ? episodeCard : rowCol.kind === "artists" ? artistTile : mediaTile
                }
                // Плитки — одни компоненты на всю полку, а не по три на каждую плитку
                Component {
                    id: mediaTile
                    MediaTile {
                        readonly property var e: parent ? parent.modelData : ({})
                        size: 168
                        cover: e.cover ?? ""
                        coverKind: e.kind === "album" || e.kind === "artist" ? e.kind : ""
                        coverArtist: e.kind === "artist" ? (e.title ?? "") : (e.subtitle ?? "").split(", ")[0]
                        coverTitle: e.kind === "album" ? (e.title ?? "") : ""
                        title: e.title ?? ""
                        subtitle: e.subtitle ?? ""
                        round: e.kind === "artist"
                        shape: e.kind === "radio" ? "flower8" : e.kind === "dj" ? "cookie12" : e.kind === "artist" ? "circle" : "softSquare"
                        badge: e.kind === "radio" ? I18n.t("RADIO") : ""
                        placeholderIcon: ({ playlist: "queue_music", album: "album", artist: "person", show: "podcasts", radio: "radio", dj: "graphic_eq" })[e.kind] ?? "album"
                        showPlay: true
                        playing: page.isPlaying(e)
                        onClicked: page.openEntry(e)
                        onPlayClicked: page.playEntry(e)
                        onMenuRequested: p => page.showMenu(e, p)
                        onHoveredChanged: {
                            if (e.kind !== "playlist")
                                return
                            const props = { playlistId: e.id, playlistTitle: e.title ?? "", cover: e.cover ?? "" }
                            hovered ? router.prewarmHover("playlist", props)
                                    : router.prewarmHoverCancel("playlist", props)
                        }
                    }
                }
                Component {
                    id: artistTile
                    MediaTile {
                        readonly property var a: parent ? parent.modelData : ({})
                        size: 148
                        round: true
                        cover: a.cover ?? ""
                        coverKind: "artist"
                        coverArtist: a.name ?? ""
                        title: a.name ?? ""
                        subtitle: I18n.t("Artist")
                        placeholderIcon: "person"
                        onClicked: Catalog.openArtist(a.artistId ?? "")
                        onMenuRequested: p => page.showMenu({ kind: "artist", uri: a.uri ?? "", title: a.name ?? "", id: a.artistId ?? "" }, p)
                    }
                }
                Component {
                    id: episodeCard
                    EpisodeCard {
                        readonly property var ep: parent ? parent.modelData : ({})
                        episode: ep
                        onClicked: Catalog.openEpisode(ep.episodeId ?? "")
                    }
                }
            }
        }
    }

    RadioSeedFinder {
        id: finder
        parent: page
        anchors.fill: parent
        z: 40
        onPicked: (uri, title) => Radio.select(uri)
    }
    Menu {
        id: tileMenu
        parent: page
        anchors.fill: parent
        z: 50
        onTriggered: (id, item) => page._menuAction(id)
    }
}
