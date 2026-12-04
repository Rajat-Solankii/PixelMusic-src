import QtQuick
import QtQuick.Layouts
import Md3
import PixelMusic.Core

// Filtered Words and Pure YouTube Music (the Android app's Settings → Filtered Words): songs whose title, artist or
// album hold one of these words, and in pure mode music videos, are kept out of the Home recommendations, the
// autoplay queue and song radios. Settings.filterWords is a JSON list; the backend reloads Home when it changes.
SettingsCard {
    id: root
    title: I18n.t("Filtered Words")
    icon: "block"

    property bool compact: false
    readonly property var defaults: ["cover", "covers", "lofi", "lo-fi", "chillhop", "slowed", "reverb"]
    readonly property var words: {
        const text = Settings.filterWords ?? ""
        if (text.trim() === "")
            return []
        try {
            const list = JSON.parse(text)
            return Array.isArray(list) ? list.map(String) : []
        } catch (e) {
            // an older comma-separated value
            return text.split(",").map(w => w.trim()).filter(w => w !== "")
        }
    }

    function save(list) { Settings.filterWords = list.length > 0 ? JSON.stringify(list) : "" }
    function add() {
        // several at once: "remix, 8d, nightcore"
        const fresh = field.text.split(",").map(w => w.trim().toLowerCase()).filter(w => w !== "")
        const list = root.words.slice()
        for (const w of fresh)
            if (!list.includes(w))
                list.push(w)
        save(list)
        field.text = ""
    }
    function remove(word) { save(root.words.filter(w => w !== word)) }

    SettingRow {
        title: I18n.t("Pure YouTube Music")
        description: I18n.t("Leave music videos out of recommendations and the autoplay queue: only audio songs")
        Switch { checked: Settings.pureYtMusic; onToggled: c => Settings.pureYtMusic = c }
    }

    // ---- current words ----
    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 8
        spacing: 8
        Label {
            Layout.fillWidth: true
            text: I18n.t("Current filtered words")
            type: "titleMedium"
        }
        Button {
            text: I18n.t("Reset")
            icon: "restart_alt"
            style: "text"
            size: "xs"
            enabled: JSON.stringify(root.words) !== JSON.stringify(root.defaults)
            onClicked: root.save(root.defaults)
        }
    }
    Label {
        Layout.fillWidth: true
        wrapMode: Text.WordWrap
        type: "bodyMedium"
        color: Theme.fgSurfaceVariant
        text: I18n.t("Songs with these words in their title, artist or album are hidden from Home recommendations, the autoplay queue and song radios. Click a word to remove it.")
    }
    Flow {
        Layout.fillWidth: true
        spacing: 8
        Repeater {
            model: root.words
            delegate: Rectangle {
                id: chip
                required property string modelData
                implicitWidth: chipRow.implicitWidth + 28
                implicitHeight: 36
                radius: 10
                color: chipArea.containsMouse ? Qt.darker(Theme.secondaryContainer, 1.08) : Theme.secondaryContainer
                Row {
                    id: chipRow
                    anchors.centerIn: parent
                    spacing: 8
                    Label {
                        anchors.verticalCenter: parent.verticalCenter
                        text: chip.modelData
                        type: "labelLarge"
                        color: Theme.fgSecondaryContainer
                    }
                    Icon {
                        anchors.verticalCenter: parent.verticalCenter
                        name: "close"
                        size: 18
                        color: Theme.fgSecondaryContainer
                    }
                }
                MouseArea {
                    id: chipArea
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.remove(chip.modelData)
                }
            }
        }
    }
    Label {
        visible: root.words.length === 0
        text: I18n.t("No filter words. Nothing is hidden.")
        type: "bodyMedium"
        color: Theme.fgSurfaceVariant
    }

    // ---- add ----
    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 8
        spacing: 12
        TextField {
            id: field
            Layout.fillWidth: true
            label: I18n.t("Add filter word")
            placeholderText: I18n.t("e.g. cover, lofi, acoustic, remix")
            leadingIcon: "add"
            onAccepted: root.add()
        }
        IconButton {
            icon: "add"
            style: "filled"
            enabled: field.text.trim() !== ""
            onClicked: root.add()
        }
    }

    // ---- how it works ----
    Label {
        Layout.fillWidth: true
        Layout.topMargin: 8
        text: I18n.t("How filter words work")
        type: "titleSmall"
    }
    Label {
        Layout.fillWidth: true
        wrapMode: Text.WordWrap
        type: "bodyMedium"
        color: Theme.fgSurfaceVariant
        text: I18n.t("Words match whole words, ignoring case. \"cover\" catches covers in the title (\"(Piano Cover)\", \"- Cover\", \"acoustic cover\") and cover artists, but keeps real songs such as \"Cover Me\" or \"Under Cover of Darkness\". \"lofi\", \"slowed\" and \"reverb\" catch lo-fi and slowed + reverb versions. Playlists, albums and search results you open yourself are not filtered.")
    }
}
