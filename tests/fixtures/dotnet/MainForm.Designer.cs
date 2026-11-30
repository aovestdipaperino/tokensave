partial class MainForm
{
    private void InitializeComponent()
    {
        this.saveButton = new System.Windows.Forms.Button();
        this.saveButton.Click += new System.EventHandler(this.Save);
        this.saveButton.MouseClick += this.Ambiguous;
        this.other.Click += this.Decoy;
    }
}
