import QtQuick
import QtQuick.Layouts
import Md3
import PixelMusic.Core

// "Import playlist": a YouTube / YouTube Music or Spotify playlist link → Library.importPlaylist(link, ""). The songs
// are found on YouTube Music and saved as a local playlist under the source playlist's own name (no account needed;
// with YouTube Music playlist sync on it is mirrored there too). The import runs in the background: closing the
// window leaves it running, with its progress in the sidebar (ImportProgressCard). Progress and result: the
// Library.import* properties.
Item {
    id: root

    property bool opened: false
    // нажали «Импорт» в этом открытии: до этого прошлый итог не показывается
    property bool started: false
    readonly property bool running: Library.importRunning
    readonly property bool finished: started && !running
    readonly property bool canImport: field.text.trim() !== "" && !running

    // the saved local playlist opens in Main (the router lives there)
    signal openPlaylist(string uri, string title)

    function open() {
        opened = true
        // an import still running: the window shows its progress (opened again from the sidebar card)
        if (running) {
            started = true
            return
        }
        field.text = ""
        started = false
        field.inputItem.forceActiveFocus()
    }
    // closing leaves a running import going on in the background (the sidebar shows its progress)
    function close() { opened = false }
    function stop() {
        Library.cancelImport()
        started = false
    }
    function submit() {
        const text = field.text.trim()
        if (!canImport)
            return
        started = true
        // "": the playlist keeps the source playlist's own name
        Library.importPlaylist(text, "")
    }
    function statusText() {
        if (running)
            return Library.importTotal > 0 ? I18n.t("Matching songs: {0} of {1}", Library.importDone, Library.importTotal)
                                           : I18n.t("Reading the playlist…")
        if (Library.importError !== "")
            return Library.importError
        const found = I18n.t("Found {0} of {1} songs", Library.importTracks ? Library.importTracks.count : 0, Library.importTotal)
        return Library.importPlaylistUri !== ""
            ? found + ". " + I18n.t("Saved as the local playlist “{0}”.", Library.importTitle)
            : found
    }

    anchors.fill: parent
    visible: opened || scrim.opacity > 0

    Rectangle {
        id: scrim
        anchors.fill: parent
        color: Qt.alpha(Theme.scrim, 0.32)
        opacity: root.opened ? 1 : 0
        Behavior on opacity { NumberAnimation { duration: Theme.motion.effectsFast } }
        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onPressed: root.close()
            onWheel: wheel => {}
        }
    }

    Rectangle {
        id: card
        anchors.centerIn: parent
        width: Math.min(440, parent.width - 48)
        implicitHeight: content.implicitHeight + 48
        height: implicitHeight
        radius: Theme.shape.extraLarge
        color: Theme.surfaceContainerHigh
        scale: root.opened ? 1 : 0.92
        opacity: root.opened ? 1 : 0
        Behavior on scale { NumberAnimation { duration: Theme.motion.spatialFast; easing.type: Easing.OutBack } }
        Behavior on opacity { NumberAnimation { duration: Theme.motion.effectsFast } }
        Keys.onEscapePressed: root.close()

        Elevation { target: card; level: 3 }

        // клики по карточке не закрывают диалог
        MouseArea { anchors.fill: parent; acceptedButtons: Qt.AllButtons }

        ColumnLayout {
            id: content
            anchors.fill: parent
            anchors.margins: 24
            spacing: 16

            Label { text: I18n.t("Import playlist"); type: "headlineSmall" }

            Label {
                Layout.fillWidth: true
                text: I18n.t("Paste a YouTube Music, YouTube or Spotify playlist link. Its songs are found on YouTube Music.")
                type: "bodyMedium"
                color: Theme.fgSurfaceVariant
                wrapMode: Text.WordWrap
            }

            SearchField {
                id: field
                Layout.fillWidth: true
                enabled: !root.running
                placeholder: I18n.t("Playlist link")
                leadingIcon: "link"
                onAccepted: root.submit()
                Keys.onEscapePressed: root.close()
            }

            ColumnLayout {
                Layout.fillWidth: true
                visible: root.started
                spacing: 8
                WavyProgress {
                    Layout.fillWidth: true
                    visible: root.running
                    value: Library.importTotal > 0 ? Math.min(1, Library.importDone / Library.importTotal) : 0
                }
                // the song count on the left, the percentage on the right
                RowLayout {
                    Layout.fillWidth: true
                    visible: root.running && Library.importTotal > 0
                    Label {
                        Layout.fillWidth: true
                        text: I18n.t("{0} of {1} songs", Library.importDone, Library.importTotal)
                        type: "labelMedium"
                        color: Theme.fgSurfaceVariant
                    }
                    Label {
                        text: Math.round(Math.min(1, Library.importDone / Math.max(1, Library.importTotal)) * 100) + "%"
                        type: "labelMedium"
                        color: Theme.primary
                    }
                }
                Label {
                    Layout.fillWidth: true
                    visible: !root.running || Library.importTotal === 0
                    text: root.statusText()
                    type: "bodyMedium"
                    color: root.finished && Library.importError !== "" ? Theme.error : Theme.fgSurfaceVariant
                    wrapMode: Text.WordWrap
                }
            }

            RowLayout {
                Layout.alignment: Qt.AlignRight
                spacing: 8
                // while it runs: stop it, or hide the window and let it go on in the background
                Button {
                    visible: root.running
                    text: I18n.t("Stop import")
                    style: "text"
                    onClicked: root.stop()
                }
                Button {
                    text: root.running ? I18n.t("Run in background") : root.finished ? I18n.t("Close") : I18n.t("Cancel")
                    style: root.running ? "tonal" : "text"
                    onClicked: root.close()
                }
                Button {
                    visible: root.finished && Library.importPlaylistUri !== ""
                    text: I18n.t("Open")
                    onClicked: {
                        root.openPlaylist(Library.importPlaylistUri, Library.importTitle)
                        root.close()
                    }
                }
                Button {
                    visible: root.finished && Library.importPlaylistUri === "" && Library.importTracks
                             && Library.importTracks.count > 0
                    text: I18n.t("Play")
                    onClicked: {
                        Player.playFrom(Library.importTracks, 0)
                        root.close()
                    }
                }
                Button {
                    visible: !root.finished
                    text: I18n.t("Import")
                    enabled: root.canImport
                    onClicked: root.submit()
                }
            }
        }
    }
}
