/*
ApexPad — Battery Meter Visual Tests
Copyright (C) 2026 Flavio Morales
GNU General Public License v3
*/

using DS4Windows;
using DS4WinWPF.DS4Forms.ViewModels;

namespace DS4WindowsTests
{
    [TestClass]
    public class BatteryMeterTests
    {
        /// <summary>
        /// Verifica umbrales de color (rojo/amarillo/verde), ancho de barra, estado de carga y tooltips del medidor.
        /// </summary>
        [TestMethod]
        public void ComputeBatteryVisuals_ColorThresholdsAndFillWidths()
        {
            var empty = CompositeDeviceModel.ComputeBatteryVisuals(0, false, ConnectionType.BT);
            Assert.AreEqual("0%", empty.PercentText);
            Assert.AreEqual(0.0, empty.FillWidth);
            Assert.AreEqual(CompositeDeviceModel.BATTERY_COLOR_LOW, empty.FillColor);
            Assert.IsTrue(empty.IsLow);
            Assert.IsFalse(empty.IsCharging);

            var low = CompositeDeviceModel.ComputeBatteryVisuals(20, false, ConnectionType.BT);
            Assert.AreEqual("20%", low.PercentText);
            Assert.AreEqual(4.0, low.FillWidth);
            Assert.AreEqual(CompositeDeviceModel.BATTERY_COLOR_LOW, low.FillColor);
            Assert.IsTrue(low.IsLow);
            StringAssert.Contains(low.ToolTip, "Batería baja (Bluetooth)");

            var lowCharging = CompositeDeviceModel.ComputeBatteryVisuals(15, true, ConnectionType.USB);
            Assert.AreEqual("15%", lowCharging.PercentText);
            Assert.AreEqual(CompositeDeviceModel.BATTERY_COLOR_LOW, lowCharging.FillColor);
            Assert.IsTrue(lowCharging.IsCharging);
            Assert.IsFalse(lowCharging.IsLow);
            StringAssert.Contains(lowCharging.ToolTip, "Cargando (USB)");

            var medium = CompositeDeviceModel.ComputeBatteryVisuals(50, false, ConnectionType.SONYWA);
            Assert.AreEqual("50%", medium.PercentText);
            Assert.AreEqual(10.0, medium.FillWidth);
            Assert.AreEqual(CompositeDeviceModel.BATTERY_COLOR_MEDIUM, medium.FillColor);
            Assert.IsFalse(medium.IsLow);
            StringAssert.Contains(medium.ToolTip, "Adaptador Sony");

            var highCharging = CompositeDeviceModel.ComputeBatteryVisuals(54, true, ConnectionType.USB);
            Assert.AreEqual("54%", highCharging.PercentText);
            Assert.AreEqual(10.8, highCharging.FillWidth);
            Assert.AreEqual(CompositeDeviceModel.BATTERY_COLOR_HIGH, highCharging.FillColor);
            Assert.IsTrue(highCharging.IsCharging);

            var full = CompositeDeviceModel.ComputeBatteryVisuals(100, true, ConnectionType.USB);
            Assert.AreEqual("100%", full.PercentText);
            Assert.AreEqual(CompositeDeviceModel.BATTERY_BAR_MAX_FILL_WIDTH, full.FillWidth);
            Assert.AreEqual(CompositeDeviceModel.BATTERY_COLOR_HIGH, full.FillColor);
            StringAssert.Contains(full.ToolTip, "Carga completa (USB)");
        }

        /// <summary>
        /// Verifica que valores fuera de rango y niveles bajos no nulos se acoten correctamente sin ocultar la barra.
        /// </summary>
        [TestMethod]
        public void ComputeBatteryVisuals_ClampsOutOfRangeAndKeepsMinimumVisibleBar()
        {
            var under = CompositeDeviceModel.ComputeBatteryVisuals(-10, false, ConnectionType.BT);
            Assert.AreEqual("0%", under.PercentText);
            Assert.AreEqual(0.0, under.FillWidth);

            var tiny = CompositeDeviceModel.ComputeBatteryVisuals(5, false, ConnectionType.BT);
            Assert.AreEqual("5%", tiny.PercentText);
            Assert.AreEqual(2.0, tiny.FillWidth);

            var over = CompositeDeviceModel.ComputeBatteryVisuals(140, true, ConnectionType.USB);
            Assert.AreEqual("100%", over.PercentText);
            Assert.AreEqual(CompositeDeviceModel.BATTERY_BAR_MAX_FILL_WIDTH, over.FillWidth);
        }

        /// <summary>
        /// Regresión: verifica que en DS4 por USB los niveles 10 (trickle 100%) y 11 (FULL) reporten 100% en lugar de estancarse en 90%.
        /// </summary>
        [TestMethod]
        public void CalculateBatteryPercentage_UsbLevel10And11ReportFull100Percent()
        {
            Assert.AreEqual(60, DS4Device.CalculateBatteryPercentage(0x16, out bool chg6));
            Assert.IsTrue(chg6);

            Assert.AreEqual(90, DS4Device.CalculateBatteryPercentage(0x19, out bool chg9));
            Assert.IsTrue(chg9);

            Assert.AreEqual(100, DS4Device.CalculateBatteryPercentage(0x1A, out bool chg10));
            Assert.IsTrue(chg10);

            Assert.AreEqual(100, DS4Device.CalculateBatteryPercentage(0x1B, out bool chg11));
            Assert.IsTrue(chg11);

            Assert.AreEqual(50, DS4Device.CalculateBatteryPercentage(0x04, out bool bt4));
            Assert.IsFalse(bt4);

            Assert.AreEqual(100, DS4Device.CalculateBatteryPercentage(0x08, out bool bt8));
            Assert.IsFalse(bt8);
        }
    }
}
