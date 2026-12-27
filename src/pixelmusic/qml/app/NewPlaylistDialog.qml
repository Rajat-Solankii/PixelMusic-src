import QtQuick
import QtQuick.Layouts
import Md3
import PixelMusic.Core

// Диалог «Новый плейлист»: название + видимость (Public / Private / Unlisted / Local) → Library.createPlaylistWithOptions.
Item {
    id: root

    property var track: null
    property bool opened: false
    property string visibility: "private"

    readonly property bool isLocalTrack: track !== null && (track.uri ?? "").startsWith("local:track:")
    readonly property bool isYouTubeTrack: track !== null && (track.uri ?? "").startsWith("youtube:track:")
    readonly property bool hasYouTube: Auth.youtubeSignedIn
    readonly property bool hasSpotify: Auth.state === "signedIn"
    readonly property string hintText: isLocalTrack
        ? I18n.t("Local files can only be added to local playlists.")
        : (!hasYouTube && !hasSpotify)
            ? I18n.t("Sign in to create a YouTube Music playlist.")
            : (!hasYouTube && hasSpotify && !isYouTubeTrack)
                ? I18n.t("Sign in to YouTube Music for unlisted playlists.")
                : ""

    readonly property var options: [
        { id: "public",   title: I18n.t("Public"),   sub: I18n.t("Anyone can find it"),    icon: "public" },
        { id: "private",  title: I18n.t("Private"),  sub: I18n.t("Only you can view"),     icon: "lock" },
        { id: "unlisted", title: I18n.t("Unlisted"), sub: I18n.t("Anyone with the link"),  icon: "link" },
        { id: "local",    title: I18n.t("Local"),    sub: I18n.t("Only on this computer"), icon: "computer" }
    ]

    function canPick(id) {
        if (id === "local")
            return true
        if (isLocalTrack)
            return false
        if (id === "unlisted")
            return hasYouTube
        return hasYouTube || (hasSpotify && !isYouTubeTrack)
    }

    function open(t) {
        track = t ?? null
        field.text = ""
        visibility = canPick("private") ? "private" : "local"
        opened = true
        field.inputItem.forceActiveFocus()
    }
    function close() { opened = false }
    function submit() {
        const title = field.text.trim()
        if (title === "" || !canPick(visibility))
            return
        const hasTrack = track !== null && ((track.trackId ?? "") !== "" || (track.uri ?? "") !== "")
        Library.createPlaylistWithOptions(title, hasTrack ? track : ({}), visibility)
        close()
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
        width: Math.min(468, parent.width - 48)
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

            Label { text: I18n.t("New playlist"); type: "headlineSmall" }

            SearchField {
                id: field
                Layout.fillWidth: true
                placeholder: I18n.t("Name")
                leadingIcon: "queue_music"
                onAccepted: root.submit()
                Keys.onEscapePressed: root.close()
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 8

                Label {
                    text: I18n.t("Visibility")
                    type: "labelLarge"
                    color: Theme.fgSurfaceVariant
                }

                GridLayout {
                    Layout.fillWidth: true
                    columns: 2
                    columnSpacing: 8
                    rowSpacing: 8

                    Repeater {
                        model: root.options

                        delegate: Item {
                            id: tile

                            required property var modelData
                            readonly property string optionId: modelData.id
                            readonly property bool available: root.canPick(optionId)
                            readonly property bool selected: root.visibility === optionId

                            Layout.fillWidth: true
                            Layout.fillHeight: true
                            Layout.preferredWidth: 1
                            implicitHeight: tileRow.implicitHeight + 22
                            opacity: available ? 1 : 0.42

                            Rectangle {
                                id: tileBg
                                anchors.fill: parent
                                radius: tile.selected ? 18 : 12
                                color: tile.selected ? Theme.primaryContainer : Theme.surfaceContainerHighest
                                Behavior on radius { NumberAnimation { duration: Theme.motion.spatialFast; easing.type: Easing.OutBack } }
                                Behavior on color { enabled: !Theme.transitioning; ColorAnimation { duration: Theme.motion.effectsDefault } }
                            }

                            RowLayout {
                                id: tileRow
                                anchors.fill: parent
                                anchors.leftMargin: 12
                                anchors.rightMargin: 10
                                anchors.topMargin: 11
                                anchors.bottomMargin: 11
                                spacing: 10

                                Icon {
                                    tight: true
                                    name: tile.modelData.icon
                                    size: 20
                                    fill: tile.selected ? 1 : 0
                                    color: tile.selected ? Theme.fgPrimaryContainer : Theme.fgSurfaceVariant
                                    Layout.alignment: Qt.AlignVCenter
                                }

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 1

                                    Label {
                                        Layout.fillWidth: true
                                        text: tile.modelData.title
                                        type: "labelLarge"
                                        color: tile.selected ? Theme.fgPrimaryContainer : Theme.fgSurface
                                        elide: Text.ElideRight
                                    }
                                    Label {
                                        Layout.fillWidth: true
                                        text: tile.modelData.sub
                                        type: "bodySmall"
                                        color: tile.selected ? Qt.alpha(Theme.fgPrimaryContainer, 0.8) : Theme.fgSurfaceVariant
                                        wrapMode: Text.WordWrap
                                        maximumLineCount: 2
                                        elide: Text.ElideRight
                                    }
                                }

                                Icon {
                                    tight: true
                                    name: "check"
                                    size: 16
                                    color: Theme.fgPrimaryContainer
                                    opacity: tile.selected ? 1 : 0
                                    scale: tile.selected ? 1 : 0.5
                                    Layout.alignment: Qt.AlignVCenter
                                    Behavior on opacity { NumberAnimation { duration: Theme.motion.effectsFast } }
                                    Behavior on scale { NumberAnimation { duration: Theme.motion.spatialFast; easing.type: Easing.OutBack } }
                                }
                            }

                            StateLayer {
                                anchors.fill: parent
                                enabled: tile.available
                                radius: tileBg.radius
                                color: tile.selected ? Theme.fgPrimaryContainer : Theme.fgSurfaceVariant
                                onClicked: root.visibility = tile.optionId
                            }
                        }
                    }
                }

                Label {
                    Layout.fillWidth: true
                    visible: root.hintText !== ""
                    text: root.hintText
                    type: "bodySmall"
                    color: Theme.fgSurfaceVariant
                    wrapMode: Text.WordWrap
                }
            }

            RowLayout {
                Layout.alignment: Qt.AlignRight
                spacing: 8
                Button { text: I18n.t("Cancel"); style: "text"; onClicked: root.close() }
                Button {
                    text: I18n.t("Create")
                    enabled: field.text.trim() !== "" && root.canPick(root.visibility)
                    onClicked: root.submit()
                }
            }
        }
    }
}
