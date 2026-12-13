// Honey KDE/Qt typographic specimen.
//
// Renders a deterministic page through Qt's real text stack (QFontEngineFT -> libfreetype.so.6)
// so the same binary can be compared with the system FreeType and with Honey.
//
// Build:
//   g++ -O2 -fPIC examples/qt_specimen.cpp -o /tmp/qt_specimen $(pkg-config --cflags --libs Qt6Widgets)
// Usage:
//   /tmp/qt_specimen                 interactive window (inspect inside the Plasma session)
//   /tmp/qt_specimen --grab out.png  offscreen raster render of the widget, then exit
//   HONEY_SPECIMEN_FAMILY="Inter Variable" /tmp/qt_specimen ...   use another family (default Noto Sans)

#include <QApplication>
#include <QFont>
#include <QFontDatabase>
#include <QFontInfo>
#include <QPainter>
#include <QPixmap>
#include <QWidget>

namespace {

const char *kPangram = "Sphinx of black quartz, judge my vow 0123456789 aeg ñ á";

QString family() {
    const QByteArray env = qgetenv("HONEY_SPECIMEN_FAMILY");
    return env.isEmpty() ? QStringLiteral("Noto Sans") : QString::fromUtf8(env);
}

class Specimen : public QWidget {
public:
    Specimen() { setFixedSize(1200, 940); }

protected:
    void paintEvent(QPaintEvent *) override {
        QPainter p(this);
        p.fillRect(rect(), QColor(0xFF, 0xFF, 0xFF));
        p.setPen(QColor(0x1D, 0x1D, 0x1F));

        double y = 24;
        QFont base(family());
        QFontInfo info(base);
        QFont label("Noto Sans Mono", 8);

        p.setFont(label);
        p.drawText(QPointF(16, y), QString("family=%1 style=%2 qt=%3")
                                       .arg(info.family(), info.styleName(), qVersion()));
        y += 22;

        // 1. Optical size ramp (stem darkening curve 8pt..28pt).
        const int sizes[] = {8, 9, 10, 11, 12, 13, 14, 16, 20, 28};
        for (int pt : sizes) {
            QFont f(family(), pt);
            p.setFont(label);
            p.drawText(QPointF(16, y + pt), QString::number(pt) + "pt");
            p.setFont(f);
            p.drawText(QPointF(70, y + pt), kPangram);
            y += pt * 1.9 + 4;
        }

        // 2. Weight axis (variable font named instances / synthetic emboldening).
        const QFont::Weight weights[] = {QFont::Light, QFont::Normal, QFont::Medium,
                                         QFont::DemiBold, QFont::Bold, QFont::Black};
        const char *names[] = {"300", "400", "500", "600", "700", "900"};
        for (int i = 0; i < 6; ++i) {
            QFont f(family(), 11);
            f.setWeight(weights[i]);
            p.setFont(label);
            p.drawText(QPointF(16, y + 14), names[i]);
            p.setFont(f);
            p.drawText(QPointF(70, y + 14), kPangram);
            y += 26;
        }

        // 3. Italic and bold italic.
        QFont it(family(), 11);
        it.setItalic(true);
        p.setFont(it);
        p.drawText(QPointF(70, y + 14), kPangram);
        y += 26;
        it.setBold(true);
        p.setFont(it);
        p.drawText(QPointF(70, y + 14), kPangram);
        y += 30;

        // 4. Monospace (Kate / Konsole).
        QFont mono("Noto Sans Mono", 10);
        p.setFont(mono);
        p.drawText(QPointF(70, y + 14), "fn main() { let x: u32 = 0x1F; } // il1| O0 {}[]");
        y += 30;

        // 5. Subpixel positioning: same stem at x + 0, 0.25, 0.5, 0.75.
        QFont stem(family(), 16);
        p.setFont(stem);
        for (int i = 0; i < 4; ++i) {
            p.drawText(QPointF(70 + i * 40 + i * 0.25, y + 20), "lI");
        }
        p.setFont(label);
        p.drawText(QPointF(260, y + 20), "subpixel x+0 / +0.25 / +0.50 / +0.75");
        y += 36;

        // 6. Dark mode panel: linear-gamma blending check.
        QRectF dark(0, y, width(), height() - y);
        p.fillRect(dark, QColor(0x1E, 0x1E, 0x1E));
        p.setPen(QColor(0xF5, 0xF5, 0xF7));
        double dy = y + 26;
        for (int pt : {9, 11, 13}) {
            QFont f(family(), pt);
            p.setFont(f);
            p.drawText(QPointF(70, dy), kPangram);
            dy += pt * 1.9 + 6;
        }
    }
};

} // namespace

int main(int argc, char **argv) {
    QString grabPath;
    for (int i = 1; i + 1 < argc; ++i) {
        if (QString(argv[i]) == "--grab") {
            grabPath = argv[i + 1];
        }
    }
    if (!grabPath.isEmpty()) {
        qputenv("QT_QPA_PLATFORM", "offscreen");
    }
    QApplication app(argc, argv);
    Specimen w;
    if (!grabPath.isEmpty()) {
        return w.grab().save(grabPath) ? 0 : 1;
    }
    w.setWindowTitle("Honey Qt Specimen");
    w.show();
    return app.exec();
}
