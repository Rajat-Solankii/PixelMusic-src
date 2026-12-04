import QtQuick
import QtQuick.Layouts
import Md3
import PixelMusic.Core

// "Add to YouTube Music" when the account already has a playlist of that name: the user picks another one. The
// name is checked as it is typed (Library.youtubePlaylistNamed); a name still taken keeps the button disabled.
Item {
    id: root

    property bool opened: false
    property string playlistId
    readonly property string name: field.text.trim()
    readonly property bool taken: name !== "" && Library.youtubePlaylistNamed(name)

    function open(id, title) {
        playlistId = id
        field.text = title
        opened = true
        field.inputItem.forceActiveFocus()
        field.inputItem.selectAll()
    }
    function close() { opened = false }
    function submit() {
        if (name === "" || taken)
            return
        Library.copyLocalToYouTube(playlistId, name)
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
        width: Math.min(420, parent.width - 48)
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
        MouseArea { anchors.fill: parent; acceptedButtons: Qt.AllButtons }

        ColumnLayout {
            id: content
            anchors.fill: parent
            anchors.margins: 24
            spacing: 16

            Label { text: I18n.t("Add to YouTube Music"); type: "headlineSmall" }
            Label {
                Layout.fillWidth: true
                text: I18n.t("Your YouTube Music account already has a playlist with this name. Choose another name for the copy.")
                type: "bodyMedium"
                color: Theme.fgSurfaceVariant
                wrapMode: Text.WordWrap
            }
            SearchField {
                id: field
                Layout.fillWidth: true
                placeholder: I18n.t("Playlist name")
                leadingIcon: "queue_music"
                onAccepted: root.submit()
                Keys.onEscapePressed: root.close()
            }
            Label {
                Layout.fillWidth: true
                visible: root.taken
                text: I18n.t("That name is taken too")
                type: "bodySmall"
                color: Theme.error
            }
            RowLayout {
                Layout.alignment: Qt.AlignRight
                spacing: 8
                Button { text: I18n.t("Cancel"); style: "text"; onClicked: root.close() }
                Button {
                    text: I18n.t("Add")
                    enabled: root.name !== "" && !root.taken
                    onClicked: root.submit()
                }
            }
        }
    }
}
