
class Queries {
    void Run(string table) {
        var ordinary = "SELECT Email FROM Customers WHERE Secret = 'private-marker'";
        var verbatim = @"SELECT Id FROM Accounts";
        var raw = """
            SELECT Name FROM Teams
            """;
        var concatenated = "SELECT Id " + ("FROM Orders");
        var interpolated = $"SELECT Id FROM {table}";
        var dynamic = "SELECT Id FROM " + table;
        var prose = "Select a file";
        var procedure = "EXEC dbo.RefreshCache";
    }
}
