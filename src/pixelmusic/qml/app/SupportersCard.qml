import QtQuick
import QtQuick.Layouts
import Md3
import PixelMusic.Core

// Settings → About: Supporters / donors list from ianshulyadav/ThePixelMusic (metadata/supporters/supporters.json).
// Ships with the current list as an offline fallback, then refreshes from GitHub in the background.
SettingsCard {
    id: root
    title: I18n.t("Supporters")
    icon: "groups"
    grouped: true

    readonly property string rawUrl: "https://raw.githubusercontent.com/ianshulyadav/ThePixelMusic/main/metadata/supporters/supporters.json"
    readonly property var usdRates: ({
        USD: 1.0,
        INR: 0.012,
        EUR: 1.08,
        GBP: 1.27,
        CAD: 0.73,
        AUD: 0.66,
        JPY: 0.0067
    })
    readonly property var tickerPhrases: [
        I18n.t("Thanks for the support"),
        I18n.t("Means a lot"),
        I18n.t("Keeps the music playing"),
        I18n.t("Truly appreciated")
    ]
    readonly property color amountGreen: Theme.dark ? "#6DD47E" : "#2E8B3E"

    // Fallback copy matching ThePixelMusic's metadata/supporters/supporters.json so About works offline.
    readonly property var fallbackSupporters: [
        { name: "Perry Rubino", amount: 25, currency: "USD", message: "Thank You! Means a Lot" },
        { name: "Harsimran Singh", amount: 13, currency: "USD", message: "Thank You! For supporting project" },
        { name: "Francisco Vazquez Rodriguez", amount: 12, currency: "USD", message: "" },
        { name: "VCj289", amount: 500, currency: "INR", message: "" },
        { name: "Rijas Rasheed", amount: 250, currency: "INR", message: "" },
        { name: "Anis Mondal", amount: 200, currency: "INR", message: "" },
        { name: "Abhay Suman", amount: 99, currency: "INR", message: "" },
        { name: "Manish Kumar Baghel", amount: 99, currency: "INR", message: "" },
        { name: "Bhuvnedh R", amount: 60, currency: "INR", message: "" },
        { name: "VK Pavan", amount: 50, currency: "INR", message: "" },
        { name: "Arkaprova Biswas", amount: 10, currency: "INR", message: "" }
    ]

    property var supporters: sortSupporters(fallbackSupporters)
    property bool refreshing: false
    property bool refreshFailed: false

    function sortValue(s) {
        const cur = String(s.currency ?? "INR").trim().toUpperCase()
        const rate = usdRates[cur] !== undefined ? usdRates[cur] : 1.0
        return Number(s.amount ?? 0) * rate
    }

    function sortSupporters(list) {
        const cleaned = []
        for (let i = 0; i < (list?.length ?? 0); i++) {
            const s = list[i]
            const name = String(s?.name ?? "").trim()
            if (name === "")
                continue
            cleaned.push({
                name: name,
                amount: Number(s?.amount ?? 0),
                currency: String(s?.currency ?? "INR").trim().toUpperCase(),
                message: String(s?.message ?? "").trim()
            })
        }
        cleaned.sort((a, b) => {
            const d = sortValue(b) - sortValue(a)
            if (Math.abs(d) > 1e-9)
                return d
            return a.name.toLowerCase().localeCompare(b.name.toLowerCase())
        })
        return cleaned
    }

    function formattedAmount(s) {
        const n = Number(s?.amount ?? 0)
        const num = Math.abs(n % 1) < 1e-9
            ? Math.round(n).toLocaleString(Qt.locale("en_US"), "f", 0)
            : n.toLocaleString(Qt.locale("en_US"), "f", 2)
        const cur = String(s?.currency ?? "INR").toUpperCase()
        if (cur === "USD") return "$" + num
        if (cur === "INR") return "₹" + num
        if (cur === "EUR") return "€" + num
        if (cur === "GBP") return "£" + num
        if (cur === "JPY") return "¥" + num
        if (cur === "") return num
        return cur + " " + num
    }

    // The file on GitHub includes // comments and trailing commas; strip both before JSON.parse.
    function parseSupportersJson(raw) {
        try {
            const noComments = String(raw)
                .split(/\r?\n/)
                .filter(line => !line.trim().startsWith("//"))
                .join("\n")
            const normalized = noComments.replace(/,(\s*[}\]])/g, "$1")
            const parsed = JSON.parse(normalized)
            if (!parsed || !Array.isArray(parsed.supporters))
                return null
            return sortSupporters(parsed.supporters)
        } catch (e) {
            return null
        }
    }

    function refresh() {
        if (refreshing)
            return
        refreshing = true
        refreshFailed = false
        const xhr = new XMLHttpRequest()
        xhr.open("GET", rawUrl)
        xhr.onreadystatechange = function() {
            if (xhr.readyState !== XMLHttpRequest.DONE)
                return
            root.refreshing = false
            if (xhr.status >= 200 && xhr.status < 300) {
                const parsed = root.parseSupportersJson(xhr.responseText)
                if (parsed && parsed.length > 0) {
                    root.supporters = parsed
                    root.refreshFailed = false
                    return
                }
            }
            root.refreshFailed = true
        }
        xhr.send()
    }

    Component.onCompleted: refresh()

    // Subtitle + supporter count + refresh action
    RowLayout {
        Layout.fillWidth: true
        Layout.bottomMargin: 10
        spacing: 12
        Label {
            Layout.fillWidth: true
            text: root.supporters.length > 0
                ? I18n.t("{0} supporters keeping PixelMusic free and independent. Thank you!").replace("{0}", root.supporters.length)
                : I18n.t("The people keeping PixelMusic free and independent. Thank you!")
            type: "bodySmall"
            color: Theme.fgSurfaceVariant
            wrapMode: Text.WordWrap
        }
        IconButton {
            icon: "refresh"
            style: "tonal"
            size: "s"
            enabled: !root.refreshing
            onClicked: root.refresh()
        }
    }

    // Offline / failed refresh notice
    Rectangle {
        Layout.fillWidth: true
        Layout.bottomMargin: 10
        visible: root.refreshFailed
        implicitHeight: offlineRow.implicitHeight + 16
        radius: Theme.shape.medium
        color: Theme.surfaceContainerHighest
        RowLayout {
            id: offlineRow
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            anchors.margins: 12
            spacing: 8
            Icon { name: "cloud_off"; size: 16; color: Theme.fgSurfaceVariant }
            Label {
                Layout.fillWidth: true
                text: I18n.t("Couldn't refresh. Showing the saved list.")
                type: "bodySmall"
                color: Theme.fgSurfaceVariant
                wrapMode: Text.WordWrap
            }
        }
    }

    // Scrolling thank-you ticker (matches Android SupportersTicker)
    Rectangle {
        id: tickerBox
        Layout.fillWidth: true
        Layout.bottomMargin: 12
        visible: root.supporters.length > 0
        height: 36
        radius: 18
        color: Theme.surfaceContainerHighest
        clip: true

        readonly property string tickerText: {
            const parts = []
            for (let i = 0; i < root.supporters.length; i++) {
                const s = root.supporters[i]
                const phrase = root.tickerPhrases[i % root.tickerPhrases.length]
                parts.push("+" + root.formattedAmount(s) + " by " + s.name + " · " + phrase)
            }
            return parts.join("      ")
        }

        Row {
            id: tickerRow
            anchors.verticalCenter: parent.verticalCenter
            spacing: 36
            x: 16

            Label {
                id: tickerCopy1
                text: tickerBox.tickerText
                type: "labelMedium"
                color: Theme.fgSurfaceVariant
                elide: Text.ElideNone
            }
            Label {
                visible: !Theme.reducedMotion && tickerCopy1.implicitWidth > tickerBox.width
                text: tickerBox.tickerText
                type: "labelMedium"
                color: Theme.fgSurfaceVariant
                elide: Text.ElideNone
            }

            NumberAnimation on x {
                running: !Theme.reducedMotion && root.visible && tickerCopy1.implicitWidth > tickerBox.width
                loops: Animation.Infinite
                from: 16
                to: 16 - (tickerCopy1.implicitWidth + 36)
                duration: Math.max(12000, tickerCopy1.implicitWidth * 24)
            }
        }
    }

    // Ranked supporters list (grouped Material 3 Expressive rows)
    ColumnLayout {
        Layout.fillWidth: true
        spacing: 2

        Repeater {
            model: root.supporters
            delegate: Rectangle {
                id: supRow
                required property var modelData
                required property int index
                readonly property bool isFirst: index === 0
                readonly property bool isLast: index === root.supporters.length - 1
                readonly property bool isTop: index === 0
                readonly property bool isSilver: index === 1
                readonly property bool isBronze: index === 2
                Layout.fillWidth: true
                implicitHeight: Math.max(isTop ? 70 : 58, supContent.implicitHeight + (isTop ? 24 : 20))
                readonly property real _outer: Theme.shape.extraLarge
                readonly property real _inner: Theme.shape.extraSmall
                topLeftRadius: isFirst ? _outer : _inner
                topRightRadius: isFirst ? _outer : _inner
                bottomLeftRadius: isLast ? _outer : _inner
                bottomRightRadius: isLast ? _outer : _inner
                color: isTop ? Theme.tertiaryContainer : Theme.surfaceContainerHighest

                RowLayout {
                    id: supContent
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.leftMargin: 16
                    anchors.rightMargin: 16
                    spacing: 14

                    Rectangle {
                        Layout.preferredWidth: supRow.isTop ? 40 : 36
                        Layout.preferredHeight: supRow.isTop ? 40 : 36
                        radius: supRow.isTop ? 20 : 18
                        color: supRow.isTop
                            ? Theme.tertiary
                            : supRow.isSilver
                                ? Qt.alpha("#C0C7D1", Theme.dark ? 0.22 : 0.35)
                                : supRow.isBronze
                                    ? Qt.alpha("#CD8F5A", Theme.dark ? 0.24 : 0.32)
                                    : Theme.surfaceContainerHigh
                        Icon {
                            visible: supRow.isTop
                            anchors.centerIn: parent
                            name: "workspace_premium"
                            size: 20
                            fill: 1
                            color: Theme.fgTertiary
                        }
                        Label {
                            visible: !supRow.isTop
                            anchors.centerIn: parent
                            text: "#" + (supRow.index + 1)
                            type: "labelMedium"
                            weight: 700
                            color: supRow.isSilver
                                ? (Theme.dark ? "#E1E6EC" : "#4A525C")
                                : supRow.isBronze
                                    ? (Theme.dark ? "#E8B98A" : "#7A4B22")
                                    : Theme.fgSurfaceVariant
                        }
                    }

                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 3
                        Label {
                            Layout.fillWidth: true
                            text: supRow.modelData.name
                            type: supRow.isTop ? "titleMedium" : "titleSmall"
                            weight: 600
                            color: supRow.isTop ? Theme.fgTertiaryContainer : Theme.fgSurface
                            elide: Text.ElideRight
                        }
                        Label {
                            visible: supRow.modelData.message !== ""
                            Layout.fillWidth: true
                            text: supRow.modelData.message
                            type: "bodySmall"
                            color: supRow.isTop ? Qt.alpha(Theme.fgTertiaryContainer, 0.82) : Theme.fgSurfaceVariant
                            wrapMode: Text.WordWrap
                        }
                    }

                    RowLayout {
                        Layout.alignment: Qt.AlignVCenter
                        spacing: 8

                        Rectangle {
                            visible: supRow.isTop
                            implicitWidth: topBadgeLabel.implicitWidth + 14
                            implicitHeight: 24
                            radius: 12
                            color: Qt.alpha(Theme.fgTertiaryContainer, 0.14)
                            Label {
                                id: topBadgeLabel
                                anchors.centerIn: parent
                                text: I18n.t("Top supporter")
                                type: "labelSmall"
                                weight: 700
                                color: Theme.fgTertiaryContainer
                            }
                        }

                        Rectangle {
                            implicitWidth: amountLabel.implicitWidth + 18
                            implicitHeight: 28
                            radius: 14
                            color: supRow.isTop
                                ? Theme.tertiary
                                : Qt.alpha(root.amountGreen, Theme.dark ? 0.15 : 0.12)
                            Label {
                                id: amountLabel
                                anchors.centerIn: parent
                                text: "+" + root.formattedAmount(supRow.modelData)
                                type: "labelLarge"
                                weight: 700
                                color: supRow.isTop ? Theme.fgTertiary : root.amountGreen
                            }
                        }
                    }
                }
            }
        }
    }
}
